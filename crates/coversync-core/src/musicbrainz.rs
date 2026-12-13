//! Clients for the AcoustID and MusicBrainz web services, each kept to the
//! request rate the service asks for (AcoustID 3 a second, MusicBrainz 1),
//! and for MusicBrainz's cover images on the Cover Art Archive (paced at 1 a
//! second on its own throttle so covers don't queue behind lookups). Answers
//! from AcoustID and MusicBrainz are saved in a [`LookupCache`] and used
//! instead of asking again (see [`Client`]).

use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::lookups::{self, LookupCache, Service};
use crate::{Error, Result};

const USER_AGENT: &str = concat!(
    "coversync/",
    env!("CARGO_PKG_VERSION"),
    " (https://github.com/brpjerry/coversync)"
);
const ACOUSTID_URL: &str = "https://api.acoustid.org/v2/lookup";
const MUSICBRAINZ_URL: &str = "https://musicbrainz.org/ws/2";
/// Release artist credited on compilations of many artists.
pub const VARIOUS_ARTISTS: &str = "89ad4ac3-39f7-470e-963a-56509c546377";

static AGENT: LazyLock<ureq::Agent> = LazyLock::new(|| {
    ureq::Agent::config_builder()
        .user_agent(USER_AGENT)
        .timeout_global(Some(Duration::from_secs(30)))
        // Both services explain errors in a JSON body.
        .http_status_as_error(false)
        .build()
        .into()
});

/// Spaces requests to one service at least `gap` apart, across threads.
struct Throttle {
    gap: Duration,
    next: Mutex<Option<Instant>>,
}

impl Throttle {
    const fn new(gap: Duration) -> Self {
        Self {
            gap,
            next: Mutex::new(None),
        }
    }

    /// Wait for the next request slot.
    fn wait(&self) {
        let mut next = self.next.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(at) = *next {
            let now = Instant::now();
            if at > now {
                std::thread::sleep(at - now);
            }
        }
        *next = Some(Instant::now() + self.gap);
    }

    /// Push the next request slot out by at least `delay` (for Retry-After).
    fn backoff(&self, delay: Duration) {
        let mut next = self.next.lock().unwrap_or_else(|e| e.into_inner());
        let until = Instant::now() + delay;
        if next.is_none_or(|at| until > at) {
            *next = Some(until);
        }
    }
}

/// Cap server-requested Retry-After delays so a single request never stalls.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(10);

fn retry_delay(res: &ureq::http::Response<ureq::Body>, fallback: Duration) -> Duration {
    res.headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|secs| Duration::from_secs(secs).min(MAX_RETRY_AFTER))
        .unwrap_or(fallback)
}

static ACOUSTID: Throttle = Throttle::new(Duration::from_millis(340));
static MUSICBRAINZ: Throttle = Throttle::new(Duration::from_millis(1100));
static COVER_ART: Throttle = Throttle::new(Duration::from_millis(1100));

fn unreachable(service: &'static str) -> impl Fn(ureq::Error) -> Error {
    move |e| Error::Remote(format!("Couldn't reach {service}: {e}"))
}

/// Looks things up on AcoustID and MusicBrainz, answering from `cache` what
/// was asked before.
#[derive(Clone, Copy)]
pub struct Client<'a> {
    /// Where answers are saved; None to neither use nor save any.
    pub cache: Option<&'a LookupCache>,
    /// Ask the services even when an answer is saved, and save the new one.
    pub fresh: bool,
}

/// What a lookup found.
#[derive(Debug, Clone)]
pub struct Answer<T> {
    pub value: T,
    /// When the oldest saved answer it used was saved; None when the
    /// services were asked just now.
    pub saved: Option<i64>,
}

impl<T> Answer<T> {
    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> Answer<U> {
        Answer {
            value: f(self.value),
            saved: self.saved,
        }
    }
}

// ---- AcoustID ----

#[derive(Debug, Deserialize)]
struct LookupResponse {
    status: String,
    #[serde(default)]
    fingerprints: Vec<BatchEntry>,
    error: Option<ServiceError>,
}

#[derive(Debug, Deserialize)]
struct BatchEntry {
    index: usize,
    /// As sent, to be saved.
    #[serde(default)]
    results: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct ServiceError {
    #[serde(default)]
    code: i32,
    #[serde(default)]
    message: String,
}

/// One AcoustID track a fingerprint matched, with how well it matched.
#[derive(Debug, Clone, Deserialize)]
pub struct AcoustResult {
    pub id: String,
    pub score: f64,
    #[serde(default)]
    pub recordings: Vec<AcoustRecording>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AcoustRecording {
    pub id: String,
    /// As the recording is credited.
    #[serde(default)]
    pub artists: Vec<AcoustArtist>,
    #[serde(default)]
    pub releases: Vec<AcoustRelease>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AcoustArtist {
    pub name: String,
    #[serde(default)]
    pub joinphrase: String,
}

/// A release a recording appears on, as AcoustID summarizes it.
#[derive(Debug, Clone, Deserialize)]
pub struct AcoustRelease {
    pub id: String,
    /// Given only when they aren't the recording's.
    #[serde(default)]
    pub artists: Vec<AcoustArtist>,
    pub title: Option<String>,
    pub country: Option<String>,
    pub date: Option<PartialDate>,
    pub track_count: Option<u32>,
    pub medium_count: Option<u32>,
    #[serde(default)]
    pub mediums: Vec<AcoustMedium>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PartialDate {
    pub year: Option<i32>,
    pub month: Option<u32>,
    pub day: Option<u32>,
}

impl PartialDate {
    /// "2015", "2015-03" or "2015-03-29".
    pub fn text(&self) -> Option<String> {
        let year = self.year?;
        Some(match (self.month, self.day) {
            (Some(m), Some(d)) => format!("{year:04}-{m:02}-{d:02}"),
            (Some(m), None) => format!("{year:04}-{m:02}"),
            _ => format!("{year:04}"),
        })
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct AcoustMedium {
    pub position: Option<u32>,
    pub format: Option<String>,
    #[serde(default)]
    pub tracks: Vec<AcoustTrack>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AcoustTrack {
    pub position: Option<u32>,
}

/// Fingerprints sent to AcoustID in one request.
const BATCH: usize = 20;
/// What AcoustID includes with each match.
const META: &str = "recordings releases tracks compress";

/// What a fingerprint's matches are saved under. AcoustID's answer depends
/// on nothing else sent but the API key, which doesn't change it.
fn print_request(duration: u32, fingerprint: &str) -> String {
    let digest = Sha256::digest(format!("{META}\n{duration}\n{fingerprint}"));
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn unreadable(service: &str, e: impl std::fmt::Display) -> Error {
    Error::Remote(format!("{service} returned an invalid response: {e}"))
}

impl<'a> Client<'a> {
    /// The cache to answer from: none when not saving, or asking afresh.
    fn answering(&self) -> Option<&'a LookupCache> {
        self.cache.filter(|_| !self.fresh)
    }

    /// Look up Chromaprint fingerprints, each with its audio's length in
    /// seconds; the matches come back in the same order. `key` is the
    /// AcoustID API key. Only fingerprints without saved matches are sent;
    /// one AcoustID had no match for isn't saved, so it's asked about again
    /// next time, in case AcoustID has learned the recording since.
    pub fn lookup(
        &self,
        key: &str,
        prints: &[(u32, &str)],
    ) -> Result<Answer<Vec<Vec<AcoustResult>>>> {
        self.lookup_with(prints, |batch| lookup_batch(key, batch))
    }

    /// [`Client::lookup`], with `ask` sending a batch of fingerprints to
    /// AcoustID and returning each one's matches as sent.
    fn lookup_with(
        &self,
        prints: &[(u32, &str)],
        mut ask: impl FnMut(&[(u32, &str)]) -> Result<Vec<serde_json::Value>>,
    ) -> Result<Answer<Vec<Vec<AcoustResult>>>> {
        let requests: Vec<String> = prints.iter().map(|(d, f)| print_request(*d, f)).collect();
        let mut found: Vec<Option<Vec<AcoustResult>>> = vec![None; prints.len()];
        let mut saved = None;
        if let Some(cache) = self.answering() {
            for (slot, request) in found.iter_mut().zip(&requests) {
                let Some(s) = cache.get(Service::AcoustId, request) else {
                    continue;
                };
                match serde_json::from_str::<Vec<AcoustResult>>(&s.body) {
                    // Found nothing: saved by an earlier build, and asked again.
                    Ok(results) if results.is_empty() => {}
                    Ok(results) => {
                        *slot = Some(results);
                        saved = lookups::oldest(saved, Some(s.at));
                    }
                    Err(e) => {
                        tracing::warn!("a saved AcoustID answer is unreadable, asking again: {e}")
                    }
                }
            }
        }
        let missing: Vec<usize> = (0..prints.len()).filter(|&i| found[i].is_none()).collect();
        for chunk in missing.chunks(BATCH) {
            let batch: Vec<(u32, &str)> = chunk.iter().map(|&i| prints[i]).collect();
            for (&i, raw) in chunk.iter().zip(ask(&batch)?) {
                let body = raw.to_string();
                let results: Vec<AcoustResult> =
                    serde_json::from_str(&body).map_err(|e| unreadable("AcoustID", e))?;
                if let Some(cache) = self.cache {
                    if results.is_empty() {
                        cache.forget(Service::AcoustId, &requests[i]);
                    } else {
                        cache.put(Service::AcoustId, &requests[i], &body);
                    }
                }
                found[i] = Some(results);
            }
        }
        Ok(Answer {
            value: found.into_iter().map(Option::unwrap_or_default).collect(),
            saved,
        })
    }

    /// The answer to a MusicBrainz request: saved, or asked for and saved,
    /// if it's `worth_saving`. One that isn't is never used from the cache,
    /// and a fresh one drops what was saved.
    fn get<T: serde::de::DeserializeOwned>(
        &self,
        url: &str,
        query: &[(&str, &str)],
        worth_saving: impl Fn(&T) -> bool,
    ) -> Result<Answer<T>> {
        self.get_with(url, query, worth_saving, || fetch(url, query))
    }

    /// [`Client::get`], with `ask` asking MusicBrainz for the answer's body.
    fn get_with<T: serde::de::DeserializeOwned>(
        &self,
        url: &str,
        query: &[(&str, &str)],
        worth_saving: impl Fn(&T) -> bool,
        ask: impl FnOnce() -> Result<String>,
    ) -> Result<Answer<T>> {
        let request = mb_request(url, query);
        if let Some(s) = self
            .answering()
            .and_then(|cache| cache.get(Service::MusicBrainz, &request))
        {
            match serde_json::from_str(&s.body) {
                Ok(value) if worth_saving(&value) => {
                    return Ok(Answer {
                        value,
                        saved: Some(s.at),
                    });
                }
                // Not worth saving: saved by an earlier build, and asked again.
                Ok(_) => {}
                Err(e) => tracing::warn!(
                    request,
                    "a saved MusicBrainz answer is unreadable, asking again: {e}"
                ),
            }
        }
        let body = ask()?;
        let value = serde_json::from_str(&body).map_err(|e| unreadable("MusicBrainz", e))?;
        if let Some(cache) = self.cache {
            if worth_saving(&value) {
                cache.put(Service::MusicBrainz, &request, &body);
            } else {
                cache.forget(Service::MusicBrainz, &request);
            }
        }
        Ok(Answer { value, saved: None })
    }

    /// A release with its tracks, credits, labels and genres.
    pub fn release(&self, id: &str) -> Result<Answer<Release>> {
        if !is_mbid(id) {
            return Err(Error::Invalid(format!(
                "'{id}' isn't a valid MusicBrainz ID."
            )));
        }
        self.get(
            &format!("{MUSICBRAINZ_URL}/release/{id}"),
            RELEASE_QUERY,
            |_: &Release| true,
        )
    }

    /// Releases titled `album` by `artist` (if known), best matches first.
    /// A search that finds nothing isn't saved, so it's tried again next time.
    pub fn search_releases(
        &self,
        album: &str,
        artist: Option<&str>,
    ) -> Result<Answer<Vec<Release>>> {
        let mut query = format!("release:{}", phrase(album));
        if let Some(artist) = artist {
            // As credited ("X feat. Y"), or by an artist's own name when the
            // release credits them under another.
            let artist = phrase(artist);
            query += &format!(" AND (artist:{artist} OR artistname:{artist})");
        }
        self.release_search(&query)
    }

    /// Releases titled `album` credited to any of the artists `ids`.
    pub fn search_releases_by(&self, album: &str, ids: &[&str]) -> Result<Answer<Vec<Release>>> {
        let ids: Vec<String> = ids
            .iter()
            .filter(|id| is_mbid(id))
            .map(|id| format!("\"{id}\""))
            .collect();
        if ids.is_empty() {
            return Ok(Answer {
                value: Vec::new(),
                saved: None,
            });
        }
        let query = format!("release:{} AND arid:({})", phrase(album), ids.join(" OR "));
        self.release_search(&query)
    }

    /// Releases matching words of `album` credited to any of the artists `ids`.
    /// Used when an exact phrase search finds nothing (e.g. a local tag adding
    /// "Single" or using different punctuation). Returns empty when `album` has
    /// fewer than two terms, since a single-word title matches the phrase search.
    pub fn search_releases_by_terms(
        &self,
        album: &str,
        ids: &[&str],
    ) -> Result<Answer<Vec<Release>>> {
        let terms: Vec<String> = album
            .split(|c: char| !c.is_alphanumeric())
            .filter(|s| !s.is_empty())
            .take(20)
            .map(phrase)
            .collect();
        let ids: Vec<String> = ids
            .iter()
            .filter(|id| is_mbid(id))
            .map(|id| format!("\"{id}\""))
            .collect();
        if terms.len() < 2 || ids.is_empty() {
            return Ok(Answer {
                value: Vec::new(),
                saved: None,
            });
        }
        let query = format!(
            "release:({}) AND arid:({})",
            terms.join(" "),
            ids.join(" OR ")
        );
        self.release_search(&query)
    }

    /// Releases with this barcode. A 12-digit UPC is also asked for as the
    /// 13-digit EAN it's written as elsewhere, and the other way round.
    pub fn search_barcode(&self, barcode: &str) -> Result<Answer<Vec<Release>>> {
        let mut codes = vec![barcode.to_string()];
        match barcode.len() {
            12 => codes.push(format!("0{barcode}")),
            13 if barcode.starts_with('0') => codes.push(barcode[1..].to_string()),
            _ => {}
        }
        self.release_search(&format!("barcode:({})", codes.join(" OR ")))
    }

    fn release_search(&self, query: &str) -> Result<Answer<Vec<Release>>> {
        let res = self.get(
            &format!("{MUSICBRAINZ_URL}/release"),
            &[("query", query), ("limit", "15"), ("fmt", "json")],
            |r: &SearchResponse| !r.releases.is_empty(),
        )?;
        Ok(res.map(|r| r.releases))
    }

    /// Recordings with any of these ISRCs, each with the releases it's on.
    pub fn search_isrcs(&self, isrcs: &[&str]) -> Result<Answer<Vec<FoundRecording>>> {
        let query = format!("isrc:({})", isrcs.join(" OR "));
        let res = self.get(
            &format!("{MUSICBRAINZ_URL}/recording"),
            &[("query", &query), ("limit", "100"), ("fmt", "json")],
            |r: &RecordingSearch| !r.recordings.is_empty(),
        )?;
        Ok(res.map(|r| r.recordings))
    }

    /// Artists with `name` as their name, sort name or an alias, best first.
    /// A release search matches artists by name, so this finds 汐れいら,
    /// whose sort name is "Ushio Reira".
    pub fn search_artists(&self, name: &str) -> Result<Answer<Vec<FoundArtist>>> {
        let name = phrase(name);
        let query = format!("artist:{name} OR sortname:{name} OR alias:{name}");
        let res = self.get(
            &format!("{MUSICBRAINZ_URL}/artist"),
            &[("query", &query), ("limit", "5"), ("fmt", "json")],
            |r: &ArtistSearch| !r.artists.is_empty(),
        )?;
        Ok(res.map(|r| r.artists))
    }
}

/// What a release lookup asks MusicBrainz to include.
const RELEASE_QUERY: &[(&str, &str)] = &[
    (
        "inc",
        "artist-credits recordings release-groups labels isrcs genres aliases release-rels",
    ),
    ("fmt", "json"),
];

/// Save `body` as MusicBrainz's answer to a search of `entity` ("release",
/// "recording" or "artist") for `query`, as the client asks it.
#[cfg(test)]
pub(crate) fn save_search(cache: &LookupCache, entity: &str, query: &str, body: &str) {
    let limit = match entity {
        "recording" => "100",
        "artist" => "5",
        _ => "15",
    };
    let url = format!("{MUSICBRAINZ_URL}/{entity}");
    let request = mb_request(&url, &[("query", query), ("limit", limit), ("fmt", "json")]);
    cache.put(Service::MusicBrainz, &request, body);
}

/// What MusicBrainz's answer to a request is saved under: the URL and its
/// query, which says what the answer includes.
fn mb_request(url: &str, query: &[(&str, &str)]) -> String {
    format!(
        "{url} {}",
        serde_json::to_string(query).expect("a query serializes")
    )
}

/// Each fingerprint's matches, as AcoustID sent them.
fn lookup_batch(key: &str, prints: &[(u32, &str)]) -> Result<Vec<serde_json::Value>> {
    if cfg!(test) {
        return Err(Error::Remote("tests don't ask AcoustID".into()));
    }
    let mut form: Vec<(String, String)> = [
        ("client", key),
        ("meta", META),
        ("format", "json"),
        ("batch", "1"),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    for (i, (duration, fingerprint)) in prints.iter().enumerate() {
        form.push((format!("duration.{i}"), duration.to_string()));
        form.push((format!("fingerprint.{i}"), fingerprint.to_string()));
    }
    for attempt in 0.. {
        ACOUSTID.wait();
        let mut res = AGENT
            .post(ACOUSTID_URL)
            .send_form(form.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .map_err(unreachable("AcoustID"))?;
        let status = res.status().as_u16();
        if (status == 429 || status == 503) && attempt < 2 {
            std::thread::sleep(Duration::from_secs(1 + attempt));
            continue;
        }
        let body: LookupResponse = res
            .body_mut()
            .with_config()
            .limit(64 << 20)
            .read_json()
            .map_err(|e| {
                Error::Remote(format!(
                    "AcoustID returned an invalid response (HTTP {status}): {e}"
                ))
            })?;
        if body.status == "ok" {
            let mut out = vec![serde_json::Value::Array(Vec::new()); prints.len()];
            for entry in body.fingerprints {
                if let (Some(slot), Some(results)) = (out.get_mut(entry.index), entry.results) {
                    *slot = results;
                }
            }
            return Ok(out);
        }
        let err = body.error.unwrap_or(ServiceError {
            code: 0,
            message: format!("HTTP {status}"),
        });
        return Err(match err.code {
            // 4: invalid API key; 5: invalid/disabled application.
            4 | 5 => {
                Error::Invalid("AcoustID rejected the API key. Check it in Inbox setup.".into())
            }
            _ => Error::Remote(format!("AcoustID: {}", err.message)),
        });
    }
    unreachable!()
}

// ---- MusicBrainz ----

#[derive(Debug, Clone, Deserialize)]
pub struct Release {
    pub id: String,
    pub title: String,
    pub date: Option<String>,
    pub country: Option<String>,
    pub barcode: Option<String>,
    pub disambiguation: Option<String>,
    /// "Official", "Promotion", "Pseudo-Release"…
    pub status: Option<String>,
    #[serde(rename = "artist-credit", default)]
    pub artist_credit: Vec<Credit>,
    #[serde(rename = "release-group")]
    pub release_group: Option<ReleaseGroup>,
    #[serde(rename = "label-info", default)]
    pub label_info: Vec<LabelInfo>,
    #[serde(default)]
    pub media: Vec<Medium>,
    #[serde(default)]
    pub genres: Vec<Genre>,
    #[serde(rename = "text-representation")]
    pub text: Option<TextRepresentation>,
    #[serde(default)]
    pub aliases: Vec<Alias>,
    /// Links to other releases, e.g. a translated tracklist.
    #[serde(default)]
    pub relations: Vec<Relation>,
    /// What the Cover Art Archive holds for the release.
    #[serde(rename = "cover-art-archive")]
    pub cover_art: Option<CoverArtArchive>,
    /// Search results only: how well the release matched, out of 100.
    pub score: Option<u32>,
    /// Search results only: tracks across every medium.
    #[serde(rename = "track-count")]
    pub track_count: Option<u32>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Credit {
    pub name: String,
    #[serde(default)]
    pub joinphrase: String,
    pub artist: CreditArtist,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreditArtist {
    pub id: String,
    /// Its own name, which the credit may give otherwise.
    pub name: Option<String>,
    #[serde(rename = "sort-name")]
    pub sort_name: Option<String>,
    /// "Person", "Group", "Character"…
    #[serde(rename = "type")]
    pub kind: Option<String>,
    #[serde(default)]
    pub aliases: Vec<Alias>,
}

/// Another name for an artist, label or release, e.g. a romanization.
#[derive(Debug, Clone, Deserialize)]
pub struct Alias {
    pub name: String,
    pub locale: Option<String>,
    /// The name to use for its locale.
    #[serde(default)]
    pub primary: Option<bool>,
    /// "Artist name", "Legal name", "Search hint"…
    #[serde(rename = "type")]
    pub kind: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Relation {
    /// e.g. "transl-tracklisting": the target lists this release's tracks
    /// translated or transliterated.
    #[serde(rename = "type")]
    pub kind: String,
    pub direction: String,
    pub release: Option<RelatedRelease>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RelatedRelease {
    pub id: String,
    pub title: String,
    #[serde(rename = "text-representation")]
    pub text: Option<TextRepresentation>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReleaseGroup {
    pub id: String,
    #[serde(rename = "primary-type")]
    pub primary_type: Option<String>,
    #[serde(rename = "secondary-types", default)]
    pub secondary_types: Vec<String>,
    #[serde(rename = "first-release-date")]
    pub first_release_date: Option<String>,
    #[serde(default)]
    pub genres: Vec<Genre>,
    #[serde(default)]
    pub aliases: Vec<Alias>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CoverArtArchive {
    /// There is a front cover image.
    #[serde(default)]
    pub front: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LabelInfo {
    #[serde(rename = "catalog-number")]
    pub catalog_number: Option<String>,
    pub label: Option<Label>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Label {
    pub name: String,
    #[serde(rename = "sort-name")]
    pub sort_name: Option<String>,
    #[serde(default)]
    pub aliases: Vec<Alias>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Medium {
    pub position: Option<u32>,
    pub format: Option<String>,
    pub title: Option<String>,
    #[serde(rename = "track-count")]
    pub track_count: Option<u32>,
    #[serde(default)]
    pub tracks: Vec<Track>,
}

impl Medium {
    /// How many tracks it holds: those listed, or its count when none are
    /// (a DVD whose tracks MusicBrainz doesn't list, say).
    pub fn size(&self) -> u32 {
        if self.tracks.is_empty() {
            self.track_count.unwrap_or(0)
        } else {
            self.tracks.len() as u32
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Track {
    pub id: String,
    pub position: Option<u32>,
    pub title: String,
    pub length: Option<u64>,
    #[serde(rename = "artist-credit", default)]
    pub artist_credit: Vec<Credit>,
    pub recording: Option<Recording>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Recording {
    pub id: String,
    #[serde(default)]
    pub isrcs: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Genre {
    pub name: String,
    #[serde(default)]
    pub count: u32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TextRepresentation {
    pub script: Option<String>,
    pub language: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SearchResponse {
    #[serde(default)]
    releases: Vec<Release>,
}

/// A recording found by ISRC, with the releases it's on (as search results:
/// no tracklists).
#[derive(Debug, Clone, Deserialize)]
pub struct FoundRecording {
    pub id: String,
    #[serde(default)]
    pub isrcs: Vec<String>,
    #[serde(default)]
    pub releases: Vec<Release>,
}

#[derive(Debug, Deserialize)]
struct RecordingSearch {
    #[serde(default)]
    recordings: Vec<FoundRecording>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FoundArtist {
    pub id: String,
    pub name: String,
    #[serde(rename = "sort-name")]
    pub sort_name: Option<String>,
    #[serde(default)]
    pub aliases: Vec<Alias>,
}

#[derive(Debug, Deserialize)]
struct ArtistSearch {
    #[serde(default)]
    artists: Vec<FoundArtist>,
}

/// The credit as printed, e.g. "Artist feat. Other".
pub fn credit_name(credit: &[Credit]) -> String {
    credit
        .iter()
        .map(|c| format!("{}{}", c.name, c.joinphrase))
        .collect()
}

/// The credit with each artist's sort name, e.g. "Beatles, The".
pub fn credit_sort(credit: &[Credit]) -> String {
    credit
        .iter()
        .map(|c| {
            let name = c.artist.sort_name.as_deref().unwrap_or(&c.name);
            format!("{name}{}", c.joinphrase)
        })
        .collect()
}

/// MusicBrainz ids are UUIDs; anything else never reaches a URL.
pub fn is_mbid(id: &str) -> bool {
    id.len() == 36
        && id.chars().enumerate().all(|(i, c)| {
            matches!(i, 8 | 13 | 18 | 23) == (c == '-') && (c == '-' || c.is_ascii_hexdigit())
        })
}

/// The body of MusicBrainz's answer to a request.
fn fetch(url: &str, query: &[(&str, &str)]) -> Result<String> {
    if cfg!(test) {
        // Tests answer from saved lookups; one that isn't saved is a mistake.
        let request = mb_request(url, query);
        return Err(Error::Remote(format!(
            "tests don't ask MusicBrainz: {request}"
        )));
    }
    for attempt in 0.. {
        MUSICBRAINZ.wait();
        let mut req = AGENT.get(url).header("Accept", "application/json");
        for (k, v) in query {
            req = req.query(*k, *v);
        }
        let mut res = req.call().map_err(unreachable("MusicBrainz"))?;
        match res.status().as_u16() {
            200 => {
                return res
                    .body_mut()
                    .read_to_string()
                    .map_err(|e| unreadable("MusicBrainz", e));
            }
            404 => return Err(Error::NotFound),
            // Over the rate limit, or briefly unavailable.
            429 | 503 if attempt < 2 => {
                MUSICBRAINZ.backoff(retry_delay(&res, Duration::from_secs(2 + attempt)));
            }
            status => {
                return Err(Error::Remote(format!("MusicBrainz returned HTTP {status}")));
            }
        }
    }
    unreachable!()
}

/// Quote a value for a MusicBrainz (Lucene) search query.
fn phrase(value: &str) -> String {
    let escaped: String = value
        .chars()
        .flat_map(|c| {
            let special = "+-&|!(){}[]^\"~*?:\\/".contains(c);
            special.then_some('\\').into_iter().chain([c])
        })
        .collect();
    format!("\"{escaped}\"")
}

// ---- Cover Art Archive ----

const COVER_ART_URL: &str = "https://coverartarchive.org";

/// Images come from the Internet Archive, which can take a while over a big one.
static ART_AGENT: LazyLock<ureq::Agent> = LazyLock::new(|| {
    ureq::Agent::config_builder()
        .user_agent(USER_AGENT)
        .timeout_global(Some(Duration::from_secs(120)))
        .http_status_as_error(false)
        .build()
        .into()
});

/// Where a front cover came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoverFrom {
    Release,
    /// The release has none; the Cover Art Archive picked one of the group's.
    ReleaseGroup,
}

enum Fetched {
    Image(Vec<u8>),
    Missing,
    TooLarge,
}

fn fetch_image(url: &str, limit: usize, throttle: &Throttle) -> Result<Fetched> {
    let mut res = 'call: {
        for attempt in 0.. {
            throttle.wait();
            let res = ART_AGENT
                .get(url)
                .call()
                .map_err(unreachable("Cover Art Archive"))?;
            match res.status().as_u16() {
                200 => break 'call res,
                // 403 and 410: an image the Internet Archive no longer
                // serves, though the Cover Art Archive still lists it.
                403 | 404 | 410 => return Ok(Fetched::Missing),
                // Cover Art Archive sits behind MetaBrainz's rate-limiting
                // gateway (429 with Retry-After), and the Internet Archive
                // behind it has bad moments (5xx).
                status @ (429 | 500..=599) if attempt < 2 => {
                    let fallback = Duration::from_secs(attempt + if status == 429 { 2 } else { 1 });
                    throttle.backoff(retry_delay(&res, fallback));
                }
                status => {
                    return Err(Error::Remote(format!(
                        "Cover Art Archive returned HTTP {status}"
                    )));
                }
            }
        }
        unreachable!()
    };
    let length = res
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
    if length.is_some_and(|n| n > limit as u64) {
        return Ok(Fetched::TooLarge);
    }
    match res
        .body_mut()
        .with_config()
        .limit(limit as u64)
        .read_to_vec()
    {
        Ok(bytes) => Ok(Fetched::Image(bytes)),
        Err(ureq::Error::BodyExceedsLimit(_)) => Ok(Fetched::TooLarge),
        Err(e) => Err(unreachable("Cover Art Archive")(e)),
    }
}

/// The release's front cover from the Cover Art Archive, or failing that its
/// release group's: the original, or the 1200 px version when the original
/// is over `limit` bytes. None when neither has one. `release` is None when
/// MusicBrainz already says it has no front cover.
pub fn front_cover(
    release: Option<&str>,
    group: Option<&str>,
    limit: usize,
) -> Result<Option<(Vec<u8>, CoverFrom)>> {
    let places = [
        ("release", release, CoverFrom::Release),
        ("release-group", group, CoverFrom::ReleaseGroup),
    ];
    for (path, id, from) in places {
        let Some(id) = id else { continue };
        if !is_mbid(id) {
            return Err(Error::Invalid(format!(
                "'{id}' isn't a valid MusicBrainz ID."
            )));
        }
        for size in ["front", "front-1200"] {
            match fetch_image(
                &format!("{COVER_ART_URL}/{path}/{id}/{size}"),
                limit,
                &COVER_ART,
            )? {
                Fetched::Image(bytes) => return Ok(Some((bytes, from))),
                Fetched::Missing => break,
                Fetched::TooLarge => continue,
            }
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mbids_and_queries() {
        assert!(is_mbid("8bd5c2c7-af25-43d0-933c-1faf685204a6"));
        assert!(!is_mbid("8bd5c2c7-af25-43d0-933c-1faf685204a"));
        assert!(!is_mbid("../../etc/passwd-aaaaaaaaaaaaaaaaaaaaaaaaa"));
        assert!(!is_mbid("8bd5c2c7xaf25-43d0-933c-1faf685204a6"));
        assert_eq!(phrase("AC/DC: Live!"), r#""AC\/DC\: Live\!""#);
    }

    #[test]
    fn saved_answers_are_used_without_asking() {
        let cache = LookupCache::in_memory();
        let client = Client {
            cache: Some(&cache),
            fresh: false,
        };
        // No such release: asking MusicBrainz would fail.
        let id = "00000000-0000-4000-8000-00000000c0de";
        cache.put(
            Service::MusicBrainz,
            &mb_request(&format!("{MUSICBRAINZ_URL}/release/{id}"), RELEASE_QUERY),
            &format!(r#"{{"id": "{id}", "title": "Saved", "new-field": 1}}"#),
        );
        let found = client.release(id).unwrap();
        assert_eq!(found.value.title, "Saved");
        assert!(found.saved.is_some());

        // Nor would asking AcoustID, without a key.
        cache.put(
            Service::AcoustId,
            &print_request(215, "AQAAprint"),
            r#"[{"id": "a", "score": 0.9, "recordings": [{"id": "r"}]}]"#,
        );
        let found = client.lookup("", &[(215, "AQAAprint")]).unwrap();
        assert_eq!(found.value.len(), 1);
        assert_eq!(found.value[0][0].recordings[0].id, "r");
        assert!(found.saved.is_some());
        // Another fingerprint or length is another request.
        assert_ne!(
            print_request(215, "AQAAprint"),
            print_request(216, "AQAAprint")
        );
        assert_ne!(
            print_request(215, "AQAAprint"),
            print_request(215, "AQAAprinu")
        );
    }

    /// Answers AcoustID as if it knew every fingerprint but "fp7", noting
    /// what was sent.
    fn acoustid<'a>(
        sent: &'a mut Vec<Vec<String>>,
        prefix: &'a str,
    ) -> impl FnMut(&[(u32, &str)]) -> Result<Vec<serde_json::Value>> + 'a {
        move |batch| {
            sent.push(batch.iter().map(|(_, f)| f.to_string()).collect());
            Ok(batch
                .iter()
                .map(|(_, f)| match *f {
                    "fp7" => serde_json::json!([]),
                    f => serde_json::json!([{"id": format!("{prefix}-{f}"), "score": 1.0}]),
                })
                .collect())
        }
    }

    #[test]
    fn only_fingerprints_without_saved_matches_are_sent() {
        let cache = LookupCache::in_memory();
        let names: Vec<String> = (0..45).map(|i| format!("fp{i}")).collect();
        let prints: Vec<(u32, &str)> = names.iter().map(|f| (200, f.as_str())).collect();
        for f in names.iter().step_by(3) {
            let saved = format!(r#"[{{"id": "saved-{f}", "score": 1.0}}]"#);
            cache.put(Service::AcoustId, &print_request(200, f), &saved);
        }
        // Saved, but unreadable: asked about again.
        cache.put(Service::AcoustId, &print_request(200, "fp6"), "[{");
        // Saved as finding nothing (as an earlier build did): asked about again.
        cache.put(Service::AcoustId, &print_request(200, "fp9"), "[]");
        let client = Client {
            cache: Some(&cache),
            fresh: false,
        };

        let mut sent = Vec::new();
        let found = client
            .lookup_with(&prints, acoustid(&mut sent, "asked"))
            .unwrap();
        // The 30 never saved, the unreadable one and the empty one, in batches of 20.
        assert_eq!(sent.iter().map(Vec::len).collect::<Vec<_>>(), [20, 12]);
        assert!(sent.concat().contains(&"fp6".to_string()));
        assert!(sent.concat().contains(&"fp9".to_string()));
        assert!(!sent.concat().contains(&"fp3".to_string()));
        for (i, results) in found.value.iter().enumerate() {
            let expected = match i {
                7 => None,
                i if i % 3 == 0 && i != 6 && i != 9 => Some(format!("saved-fp{i}")),
                i => Some(format!("asked-fp{i}")),
            };
            assert_eq!(results.first().map(|r| &r.id), expected.as_ref(), "fp{i}");
        }
        assert!(found.saved.is_some());

        // Every match is saved now; fp7, which AcoustID didn't know, isn't.
        let mut sent = Vec::new();
        client
            .lookup_with(&prints, acoustid(&mut sent, "asked"))
            .unwrap();
        assert_eq!(sent, [["fp7"]]);

        // Fresh: everything is asked about, and the answers replace the saved ones.
        let fresh = Client {
            cache: Some(&cache),
            fresh: true,
        };
        let mut sent = Vec::new();
        let found = fresh
            .lookup_with(&prints, acoustid(&mut sent, "fresh"))
            .unwrap();
        assert_eq!(sent.concat().len(), 45);
        assert!(found.saved.is_none());
        let again = client
            .lookup_with(&prints[..1], |_| panic!("fp0 is saved"))
            .unwrap();
        assert_eq!(again.value[0][0].id, "fresh-fp0");
    }

    #[test]
    fn musicbrainz_answers_are_saved_unless_they_found_nothing() {
        let cache = LookupCache::in_memory();
        let client = Client {
            cache: Some(&cache),
            fresh: false,
        };
        let fresh = Client {
            cache: Some(&cache),
            fresh: true,
        };
        let url = format!("{MUSICBRAINZ_URL}/release");
        let query = [("query", r#"release:"X""#), ("fmt", "json")];
        let found_any = |r: &SearchResponse| !r.releases.is_empty();
        let search = |client: &Client, body: Option<&str>| {
            let res: Answer<SearchResponse> = client
                .get_with(&url, &query, found_any, || {
                    Ok(body.expect("the answer is saved").to_string())
                })
                .unwrap();
            (
                res.value.releases.first().map(|r| r.id.clone()),
                res.saved.is_some(),
            )
        };
        let nothing = r#"{"releases": []}"#;
        let r1 = r#"{"releases": [{"id": "r1", "title": "X"}]}"#;
        let r2 = r#"{"releases": [{"id": "r2", "title": "X"}]}"#;

        // Found nothing: not saved, so asked again.
        assert_eq!(search(&client, Some(nothing)), (None, false));
        assert_eq!(search(&client, Some(r1)), (Some("r1".into()), false));
        assert_eq!(search(&client, None), (Some("r1".into()), true));
        // Fresh: asked, and replaces what was saved.
        assert_eq!(search(&fresh, Some(r2)), (Some("r2".into()), false));
        assert_eq!(search(&client, None), (Some("r2".into()), true));
        // A fresh answer that found nothing drops the saved one.
        assert_eq!(search(&fresh, Some(nothing)), (None, false));
        assert_eq!(search(&client, Some(r1)), (Some("r1".into()), false));
        // An unreadable saved answer is asked for again.
        cache.put(Service::MusicBrainz, &mb_request(&url, &query), "{");
        assert_eq!(search(&client, Some(r2)), (Some("r2".into()), false));
        // So is one that found nothing, as an earlier build saved.
        cache.put(Service::MusicBrainz, &mb_request(&url, &query), nothing);
        assert_eq!(search(&client, Some(r1)), (Some("r1".into()), false));
        assert_eq!(search(&client, None), (Some("r1".into()), true));
    }

    #[test]
    fn without_a_cache_everything_is_asked_and_nothing_saved() {
        let cache = LookupCache::in_memory();
        let saving = Client {
            cache: Some(&cache),
            fresh: false,
        };
        let off = Client {
            cache: None,
            fresh: false,
        };
        let prints = [(200, "fp1"), (200, "fp2")];
        let mut sent = Vec::new();
        saving
            .lookup_with(&prints[..1], acoustid(&mut sent, "saved"))
            .unwrap();

        // fp1 is saved, but off asks about both, twice over.
        for _ in 0..2 {
            let mut sent = Vec::new();
            let found = off
                .lookup_with(&prints, acoustid(&mut sent, "off"))
                .unwrap();
            assert_eq!(sent, [["fp1", "fp2"]]);
            assert_eq!(found.value[0][0].id, "off-fp1");
            assert!(found.saved.is_none());
        }
        // And replaced nothing: fp1's saved answer is the one from before.
        let found = saving
            .lookup_with(&prints[..1], |_| panic!("fp1 is saved"))
            .unwrap();
        assert_eq!(found.value[0][0].id, "saved-fp1");
        assert!(
            cache
                .get(Service::AcoustId, &print_request(200, "fp2"))
                .is_none()
        );

        let url = format!("{MUSICBRAINZ_URL}/release/x");
        let mut asked = 0;
        for _ in 0..2 {
            let r: Answer<Release> = off
                .get_with(
                    &url,
                    RELEASE_QUERY,
                    |_| true,
                    || {
                        asked += 1;
                        Ok(r#"{"id": "x", "title": "Asked"}"#.into())
                    },
                )
                .unwrap();
            assert!(r.saved.is_none());
        }
        assert_eq!(asked, 2);
        assert!(
            cache
                .get(Service::MusicBrainz, &mb_request(&url, RELEASE_QUERY))
                .is_none()
        );
    }

    #[test]
    fn credits_join_names() {
        let credit: Vec<Credit> = serde_json::from_str(
            r#"[{"name": "Beatles", "joinphrase": " & ", "artist": {"id": "a", "sort-name": "Beatles, The"}},
                {"name": "Friend", "artist": {"id": "b"}}]"#,
        )
        .unwrap();
        assert_eq!(credit_name(&credit), "Beatles & Friend");
        assert_eq!(credit_sort(&credit), "Beatles, The & Friend");
    }

    /// A local server answering requests with each raw HTTP response in
    /// `responses` (repeating the last one); its URL and request count.
    fn answering_seq(
        responses: Vec<String>,
    ) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use std::io::{Read, Write};
        use std::sync::atomic::{AtomicUsize, Ordering};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/release/x/front", listener.local_addr().unwrap());
        let asked = std::sync::Arc::new(AtomicUsize::new(0));
        let count = asked.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut request = [0u8; 4096];
                let _ = stream.read(&mut request);
                let i = count.fetch_add(1, Ordering::SeqCst);
                let answer = &responses[i.min(responses.len() - 1)];
                let _ = stream.write_all(answer.as_bytes());
            }
        });
        (url, asked)
    }

    /// A local server answering every request with `status` and no body;
    /// its URL, and how many requests it has had.
    fn answering(status: &str) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        answering_seq(vec![format!(
            "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )])
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn a_cover_the_archive_withholds_counts_as_missing() {
        // archive.org answers 403 for an image it no longer serves, though
        // the Cover Art Archive still lists it (2026-11-28, release
        // aba24350-…): the release group's cover is tried next, or none.
        for status in ["403 Forbidden", "410 Gone"] {
            let (url, asked) = answering(status);
            assert!(
                matches!(
                    fetch_image(&url, 1 << 20, &Throttle::new(Duration::ZERO)),
                    Ok(Fetched::Missing)
                ),
                "{status}"
            );
            assert_eq!(
                asked.load(std::sync::atomic::Ordering::SeqCst),
                1,
                "{status}"
            );
        }
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn cover_art_retries_http_429_and_honors_retry_after() {
        let too_many = "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let ok = "HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nimg";
        let throttle = Throttle::new(Duration::ZERO);
        let (url, asked) = answering_seq(vec![too_many.into(), ok.into()]);
        match fetch_image(&url, 1 << 20, &throttle).unwrap() {
            Fetched::Image(bytes) => assert_eq!(bytes, b"img"),
            _ => panic!("expected image after 429 retry"),
        }
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 2);

        // Persistent 429 stops after two retries (3 attempts total).
        let (url, asked) = answering_seq(vec![too_many.into()]);
        let err = fetch_image(&url, 1 << 20, &throttle).err().unwrap();
        assert!(err.to_string().contains("429"), "{err}");
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 3);

        // Retry-After is clamped to MAX_RETRY_AFTER and falls back when absent or invalid.
        let capped = ureq::http::Response::builder()
            .status(429)
            .header("retry-after", "3600")
            .body(ureq::Body::builder().data(b"" as &[u8]))
            .unwrap();
        assert_eq!(
            retry_delay(&capped, Duration::from_secs(2)),
            MAX_RETRY_AFTER
        );
        let missing = ureq::http::Response::builder()
            .status(429)
            .body(ureq::Body::builder().data(b"" as &[u8]))
            .unwrap();
        assert_eq!(
            retry_delay(&missing, Duration::from_secs(2)),
            Duration::from_secs(2)
        );
        let invalid = ureq::http::Response::builder()
            .status(429)
            .header("retry-after", "not-a-number")
            .body(ureq::Body::builder().data(b"" as &[u8]))
            .unwrap();
        assert_eq!(
            retry_delay(&invalid, Duration::from_secs(2)),
            Duration::from_secs(2)
        );

        // Throttle::backoff delays the next wait, and a shorter backoff never
        // pulls an existing later slot earlier.
        let delayed = Throttle::new(Duration::ZERO);
        let start = Instant::now();
        delayed.backoff(Duration::from_millis(60));
        delayed.backoff(Duration::from_millis(5));
        delayed.wait();
        assert!(
            start.elapsed() >= Duration::from_millis(50),
            "elapsed={:?}",
            start.elapsed()
        );
    }
}
