//! Smart suggestions: identify an Inbox album on MusicBrainz, by its audio
//! (Chromaprint fingerprints looked up on AcoustID) where possible and by its
//! tags otherwise, then propose MusicBrainz's values for its tags: changes
//! where a tag differs, and values for tags that are empty.
//!
//! `identify` does the slow part once (reading, fingerprinting, lookups) and
//! keeps it as `Evidence`, so `suggest` can switch to another release with a
//! single MusicBrainz request. Lookups are answered from the
//! [`LookupCache`] where they were made before, so an album identified once
//! is identified again without asking either service.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use lofty::tag::TagType;
use rayon::prelude::*;
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::lookups::{LookupCache, oldest};
use crate::musicbrainz::{self as mb, AcoustResult, Medium, Release};
use crate::romanize::{self, sorts_az};
use crate::split::Splitter;
use crate::{Error, Library, Result, import, tags};

/// Kinds suggested only for empty tags: genre is a matter of taste, and a
/// differing language or AcoustID id isn't a correction.
const FILL_ONLY: &[&str] = &["genre", "language", "script", "compilation", "acoustid"];
/// AcoustID matches scoring below this are ignored.
const MIN_SCORE: f64 = 0.5;

/// What a recording credited to the album's own artist counts on top of its
/// fingerprint score: as much again, more than a release's exact track count
/// earns, so a cover AcoustID has merged into the same track (another
/// artist's single of the song) doesn't win over the album's own release.
const SAME_ARTIST: f64 = 1.0;
/// MusicBrainz search results scoring below this (out of 100) are ignored.
const MIN_SEARCH_SCORE: u32 = 70;
const MAX_CANDIDATES: usize = 8;
/// ISRCs sent in one search, enough to place any album.
const MAX_ISRCS: usize = 25;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Reading,
    Fingerprinting,
    Acoustid,
    Searching,
    Release,
    /// Fetching a romanized or translated tracklist.
    Romanizing,
}

/// Progress through an identification.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Step {
    pub stage: Stage,
    pub done: u32,
    pub total: u32,
}

impl Step {
    pub fn new(stage: Stage, done: u32, total: u32) -> Self {
        Self { stage, done, total }
    }
}

/// How the release was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Method {
    /// Fingerprints matched recordings on it.
    Acoustid,
    /// It has the barcode (or UPC) the album's files are tagged with.
    Barcode,
    /// It has the recordings the album's ISRCs name.
    Isrc,
    /// A MusicBrainz search by the album's title and artist.
    Tags,
    /// Picked from the candidates by hand.
    Chosen,
}

/// How a track was paired with the release's tracks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Via {
    Acoustid,
    /// The local track's ISRC is the release track's recording's.
    Isrc,
    Position,
    Title,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReleaseSummary {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub date: Option<String>,
    pub country: Option<String>,
    /// e.g. "CD", "2×CD" or "CD + DVD".
    pub format: Option<String>,
    pub track_count: u32,
    pub disambiguation: Option<String>,
    /// The Cover Art Archive has a front cover for the release.
    pub front_art: bool,
    /// Whose front cover stands in when the release has none.
    pub release_group: Option<String>,
}

/// A release the album might be.
#[derive(Debug, Clone, Serialize)]
pub struct Candidate {
    pub id: String,
    pub title: String,
    pub artist: Option<String>,
    pub date: Option<String>,
    pub country: Option<String>,
    pub format: Option<String>,
    pub track_count: Option<u32>,
    /// The album's tracks AcoustID found on this release.
    pub matched: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Suggestion {
    pub kind: &'static str,
    /// What the import would write without the suggestion; None if empty.
    pub current: Option<String>,
    pub value: String,
    /// When `value` is romanized: MusicBrainz's value in the original script.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original: Option<String>,
    /// The current value is `original`: the suggestion only romanizes it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub romanizes: bool,
    /// Sort name for an `artist` or `album_artist` that differs from
    /// MusicBrainz (and isn't merely being romanized): shouldn't be ticked by
    /// default unless the parent artist suggestion is accepted too.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub follows_artist: bool,
}

/// Romanized tags, for a release whose titles or names don't sort A–Z.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Romanization {
    /// The suggestions are romanized (otherwise in the original script).
    pub applied: bool,
    /// Titles and names MusicBrainz has nothing Latin for; 0 when not applied.
    pub left: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct TrackSuggestions {
    pub id: i64,
    /// None: no track on the release matched, so only album-wide values apply.
    pub via: Option<Via>,
    /// The matched track's position, e.g. "3" or "2-3" (disc 2).
    pub position: Option<String>,
    pub suggestions: Vec<Suggestion>,
}

/// What the release has that none of the album's tracks was paired with.
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum Missing {
    /// A whole disc: one the album doesn't have, or a DVD it couldn't.
    Disc {
        disc: u32,
        /// e.g. "CD" or "DVD-Video".
        format: Option<String>,
        title: Option<String>,
        tracks: u32,
    },
    Track {
        /// As a paired track's is given, e.g. "3" or "2-3" (disc 2).
        position: String,
        title: String,
        length_ms: Option<u64>,
    },
}

#[derive(Debug, Clone, Serialize)]
pub struct Identification {
    pub method: Method,
    /// None when nothing on MusicBrainz matched.
    pub release: Option<ReleaseSummary>,
    /// Releases to choose from, best first; the matched one included.
    pub candidates: Vec<Candidate>,
    /// Tracks fingerprinted, and of those, found on AcoustID.
    pub fingerprinted: u32,
    pub recognized: u32,
    pub tracks: Vec<TrackSuggestions>,
    /// The release's tracks and discs that none of the album's tracks were
    /// paired with, in its order: what the album lacks if it's this release
    /// (or tracks it has that weren't recognized). Empty when no track was
    /// paired at all.
    pub missing: Vec<Missing>,
    /// Worth knowing, e.g. why it fell back to tags.
    pub notes: Vec<String>,
    /// Present when the release doesn't sort A–Z, romanized or not.
    pub romanization: Option<Romanization>,
    /// When the oldest saved lookup used was made (seconds since the Unix
    /// epoch); None when AcoustID and MusicBrainz were asked just now.
    pub saved: Option<i64>,
    /// The release's artist, when the album's tags name an artist the
    /// release credits on none of the tracks paired with it (a cover, say):
    /// it isn't surely the album, so nothing is ticked for it by default.
    pub other_artist: Option<String>,
}

/// One of the album's tracks, as the matching sees it.
#[derive(Debug, Clone)]
struct Local {
    id: i64,
    values: HashMap<String, String>,
    tag_type: TagType,
    disc: Option<u32>,
    track: Option<u32>,
    /// AcoustID matches: (recording id, AcoustID track id, score).
    recordings: Vec<(String, String, f64)>,
}

/// What `identify` learned, kept so another release can be suggested from.
#[derive(Debug)]
pub struct Evidence {
    tracks: Vec<Local>,
    pub candidates: Vec<Candidate>,
    /// Release chosen automatically for this evidence; None when nothing
    /// matched or audio candidates were too weak to auto-select.
    auto_release: Option<String>,
    /// Says that `auto_release` replaces one that isn't Official.
    swapped: Option<String>,
    method: Method,
    fingerprinted: u32,
    recognized: u32,
    notes: Vec<String>,
    /// The lookups asked the services again rather than use saved answers;
    /// releases fetched for this evidence later do too.
    fresh: bool,
    /// When the oldest saved answer the lookups used was saved.
    saved: Option<i64>,
    /// Releases fetched so far, with when each was saved, so switching back
    /// and forth is quick.
    releases: Mutex<HashMap<String, mb::Answer<Arc<Release>>>>,
}

impl Evidence {
    /// The release chosen automatically for this evidence, if any.
    pub fn auto_release(&self) -> Option<&str> {
        self.auto_release.as_deref()
    }

    /// An identification with no release selected, keeping any weak candidates
    /// available for manual selection.
    pub fn unmatched(&self) -> Identification {
        Identification {
            method: self.method,
            release: None,
            candidates: self.candidates.clone(),
            fingerprinted: self.fingerprinted,
            recognized: self.recognized,
            tracks: Vec::new(),
            missing: Vec::new(),
            notes: self.notes.clone(),
            romanization: None,
            saved: self.saved,
            other_artist: None,
        }
    }
    fn release(&self, cache: &LookupCache, id: &str) -> Result<mb::Answer<Arc<Release>>> {
        let cached = self
            .releases
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned();
        if let Some(r) = cached {
            return Ok(r);
        }
        let client = mb::Client {
            cache,
            fresh: self.fresh,
        };
        let found = match client.release(id) {
            Err(Error::NotFound) => {
                return Err(Error::Remote(format!(
                    "MusicBrainz release {id} no longer exists."
                )));
            }
            r => r?,
        };
        let release = found.map(Arc::new);
        self.releases
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.to_string(), release.clone());
        Ok(release)
    }

    /// A Latin-script tracklist of `release`: a linked one, else one among
    /// the candidates sharing its recordings. Three are tried.
    fn tracklist(
        &self,
        cache: &LookupCache,
        release: &Release,
    ) -> Option<mb::Answer<Arc<Release>>> {
        // With a disc it doesn't list (a DVD), an edition without it can still
        // hold every listed track: either count will do.
        let total: u32 = release.media.iter().map(Medium::size).sum();
        let listed: u32 = release.media.iter().map(|m| m.tracks.len() as u32).sum();
        let linked = romanize::linked_tracklists(release);
        let others = self
            .candidates
            .iter()
            .filter(|c| {
                c.id != release.id
                    && sorts_az(&c.title)
                    && c.track_count.is_some_and(|n| n == total || n == listed)
            })
            .map(|c| &c.id)
            .filter(|id| !linked.contains(id))
            .take(2);
        linked.iter().chain(others).take(3).find_map(|id| {
            let list = self
                .release(cache, id)
                .inspect_err(|e| tracing::warn!("tracklist {id}: {e}"))
                .ok()?;
            romanize::is_tracklist_for(&list.value, release).then_some(list)
        })
    }

    /// When the automatic pick isn't an Official release, pick the Official one
    /// it stands for, if there is one. A release the album's tags name stays.
    fn prefer_official(&mut self, cache: &LookupCache) -> Result<()> {
        let tagged = consensus(&self.tracks, "mb_release_id");
        let Some(id) = self.auto_release.as_deref().filter(|id| tagged != Some(id)) else {
            return Ok(());
        };
        let picked = self.release(cache, id)?.value;
        let Some(status) = unofficial(&picked) else {
            return Ok(());
        };
        let Some(official) = self.official_for(cache, &picked) else {
            return Ok(());
        };
        let entry = match self.candidates.iter().position(|c| c.id == official.id) {
            Some(at) => self.candidates.remove(at),
            None => candidate(&official),
        };
        self.candidates.insert(0, entry);
        self.candidates.truncate(MAX_CANDIDATES);
        self.auto_release = Some(official.id.clone());
        self.swapped = Some(format!(
            "\"{}\" is marked {} on MusicBrainz, so a matching release was suggested instead.",
            picked.title,
            status.to_ascii_lowercase()
        ));
        Ok(())
    }

    /// The Official release that `source` is linked to as its tracklist in
    /// another script, or one listed that shares its recordings. Three are
    /// tried, the best listed with as many tracks first.
    fn official_for(&self, cache: &LookupCache, source: &Release) -> Option<Arc<Release>> {
        let size: u32 = source.media.iter().map(Medium::size).sum();
        let matched = self.candidates.iter().find(|c| c.id == source.id)?.matched;
        let mut alike: Vec<&Candidate> = self
            .candidates
            .iter()
            .filter(|c| c.id != source.id && c.track_count == Some(size) && c.matched == matched)
            .collect();
        // Undated ones are often pseudo-releases.
        alike.sort_by_key(|c| c.date.is_none());
        let mut linked = romanize::linked_originals(source);
        linked.sort_by_key(|id| {
            let at = self.candidates.iter().position(|c| c.id == *id);
            let same_size = at.is_some_and(|i| self.candidates[i].track_count == Some(size));
            (!same_size, at.unwrap_or(usize::MAX))
        });
        let others = alike
            .iter()
            .map(|c| &c.id)
            .filter(|id| !linked.contains(id));
        linked.iter().chain(others).take(3).find_map(|id| {
            let found = self
                .release(cache, id)
                .inspect_err(|e| tracing::warn!("official release {id}: {e}"))
                .ok()?
                .value;
            let same = linked.contains(id) || romanize::shares_recordings(source, &found);
            (same && unofficial(&found).is_none()).then_some(found)
        })
    }
}

/// The release's status, when it has one that isn't Official: a
/// pseudo-release, a withdrawn one or a bootleg, for example.
fn unofficial(release: &Release) -> Option<&str> {
    release.status.as_deref().filter(|s| *s != "Official")
}

#[derive(Debug, Deserialize)]
struct Fingerprint {
    duration: f64,
    fingerprint: String,
}

/// The installed fpcalc's version, if it's installed.
pub fn fpcalc_version() -> Option<String> {
    let out = Command::new("fpcalc").arg("-version").output().ok()?;
    // "fpcalc version 1.6.2 (FFmpeg …)"
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .nth(2)
        .map(str::to_string)
}

fn fingerprint(path: &Path) -> Result<Fingerprint> {
    let out = Command::new("fpcalc").arg("-json").arg(path).output()?;
    if !out.status.success() {
        return Err(Error::Tags(format!(
            "fpcalc couldn't read {}: {}",
            path.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    serde_json::from_slice(&out.stdout)
        .map_err(|e| Error::Tags(format!("Invalid fpcalc output for {}: {e}", path.display())))
}

/// The leading number of "3", "03" or "3/12".
fn number(v: &str) -> Option<u32> {
    let digits: String = v.trim().chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

fn year(v: &str) -> Option<i32> {
    crate::template::year(v)?.parse().ok()
}

/// For comparing: typographic punctuation as ASCII, spacing collapsed.
fn fold(v: &str) -> String {
    let mapped: String = v
        .replace('…', "...")
        .chars()
        .map(|c| match c {
            '‘' | '’' | '′' | '`' | '´' => '\'',
            '“' | '”' | '″' => '"',
            '‐' | '‑' | '‒' | '–' | '—' | '−' => '-',
            c => c,
        })
        .collect();
    mapped.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Titles compared loosely: case, punctuation and spacing ignored.
pub(crate) fn title_key(v: &str) -> String {
    v.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// A title's words, each compared as [`title_key`] does.
fn title_words(v: &str) -> HashSet<String> {
    v.split(|c: char| !c.is_alphanumeric())
        .map(title_key)
        .filter(|w| !w.is_empty())
        .collect()
}

/// A name's keys for comparing: case, punctuation and spacing ignored, and
/// a name of several words either way round ("Suzuki Masayuki" is "Masayuki
/// Suzuki").
fn name_keys(name: &str) -> [String; 2] {
    let reversed: Vec<&str> = name.split_whitespace().rev().collect();
    [name_key(name), name_key(&reversed.join(" "))]
}

/// A name as compared: its letters and digits, lowercased; one with none
/// ("!!!") as it is, lowercased.
fn name_key(name: &str) -> String {
    let key = title_key(name);
    if key.is_empty() {
        name.split_whitespace().collect::<String>().to_lowercase()
    } else {
        key
    }
}

/// The generic credit of a compilation, which says nothing of who's on it.
fn various(name: &str) -> bool {
    matches!(
        title_key(name).as_str(),
        "variousartists" | "artistsvarious"
    )
}

/// The names a track's artist and album artist tags give, split as the
/// rules split names; "Various Artists" (autofill's, often) isn't one.
fn own_artists(track: &Local, split: &Splitter) -> Vec<String> {
    ["artist", "album_artist"]
        .iter()
        .filter_map(|k| track.values.get(*k))
        .flat_map(|v| split.parts("artist", v))
        .filter(|name| !various(name))
        .collect()
}

/// The names a credit gives: each artist's, and the whole credit as printed
/// ("4ikai & Friend") split as the rules split names ("Rin (CV. Riho)").
fn credited_names<'a>(
    names: impl IntoIterator<Item = &'a str>,
    printed: &'a str,
    split: &Splitter,
) -> Vec<String> {
    let mut out = Vec::new();
    for name in names.into_iter().chain(Some(printed)) {
        if name.trim().is_empty() {
            continue;
        }
        out.push(name.to_string());
        out.extend(split.parts("artist", name));
    }
    out
}

/// Whether one of `credited` is one of the album's `own` names.
fn credited_to(own: &[String], credited: &[String]) -> bool {
    credited.iter().any(|c| {
        let keys = name_keys(c);
        own.iter().any(|o| {
            let key = name_key(o);
            !key.is_empty() && keys.contains(&key)
        })
    })
}

/// Whether `value` would change `current` in a way worth suggesting.
fn differs(kind: &str, current: &str, value: &str) -> bool {
    match kind {
        "track_number" | "track_total" | "disc_number" | "disc_total" => {
            number(current) != number(value)
        }
        // A year is as good as the full date it agrees with.
        "date" | "original_date" => year(current).is_none() || year(current) != year(value),
        // Spacing doesn't count either: "(CV. Pile)" is "(CV.Pile)".
        _ => {
            let squeeze = |v: &str| fold(v).replace(' ', "");
            squeeze(current) != squeeze(value)
        }
    }
}

/// "drum and bass" → "Drum and Bass".
fn genre_case(name: &str) -> String {
    const SMALL: &[&str] = &["and", "of", "the", "n", "in", "a"];
    name.split(' ')
        .enumerate()
        .map(|(i, word)| {
            if i > 0 && SMALL.contains(&word) {
                return word.to_string();
            }
            word.split('-')
                .map(|part| {
                    let mut c = part.chars();
                    c.next()
                        .map(|f| f.to_uppercase().chain(c).collect())
                        .unwrap_or_default()
                })
                .collect::<Vec<String>>()
                .join("-")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// "CD", "2×CD", "CD + DVD".
fn format_summary<'a>(formats: impl Iterator<Item = Option<&'a str>>) -> Option<String> {
    let mut runs: Vec<(String, u32)> = Vec::new();
    for f in formats {
        let f = f.unwrap_or("Unknown medium").to_string();
        match runs.last_mut() {
            Some((last, n)) if *last == f => *n += 1,
            _ => runs.push((f, 1)),
        }
    }
    (!runs.is_empty()).then(|| {
        runs.into_iter()
            .map(|(f, n)| if n > 1 { format!("{n}×{f}") } else { f })
            .collect::<Vec<_>>()
            .join(" + ")
    })
}

/// The value most tracks share for `kind`.
fn consensus<'a>(tracks: &'a [Local], kind: &str) -> Option<&'a str> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for t in tracks {
        if let Some(v) = t
            .values
            .get(kind)
            .map(|v| v.trim())
            .filter(|v| !v.is_empty())
        {
            *counts.entry(v).or_default() += 1;
        }
    }
    counts
        .into_iter()
        .max_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(a.0)))
        .map(|(v, _)| v)
}

/// A distinct track slot on an AcoustID candidate release.
#[derive(Hash, Eq, PartialEq)]
enum ReleaseSlot<'a> {
    Position(u32, u32),
    Recording(&'a str),
}

/// A release AcoustID's recordings appear on, with the tracks found there.
struct Tally<'a> {
    release: &'a mb::AcoustRelease,
    /// Local track index -> its best recording's match score here, a recording
    /// credited to the track's own artist counting [`SAME_ARTIST`] more.
    scores: HashMap<usize, f64>,
    /// As AcoustID credits the first recording found on it.
    credit: Option<String>,
    /// Distinct release track slots (or recordings when AcoustID omits
    /// positions) hit on this release, to keep local tracks colliding on one
    /// recording from each counting as a matched track.
    slots: HashSet<ReleaseSlot<'a>>,
}

impl Tally<'_> {
    /// At most how many tracks matched on this release: the fewest of the
    /// local tracks hitting it, the distinct slots hit, and its track count.
    /// Can be one too many when a track hitting two slots hides two sharing one.
    fn matched_count(&self) -> usize {
        let distinct = self.scores.len().min(self.slots.len());
        match self.release.track_count {
            Some(c) if c > 0 => distinct.min(c as usize),
            _ => distinct,
        }
    }

    /// `recognized`: tracks AcoustID linked to recordings at all. What else
    /// fits the album counts for each of them. In millionths, so that equal
    /// releases rank exactly alike.
    fn rank(&self, tracks: &[Local], recognized: usize) -> i64 {
        let mut scores: Vec<f64> = self.scores.values().copied().collect();
        scores.sort_by(|a, b| b.total_cmp(a));
        let mut score: f64 = scores.iter().take(self.matched_count()).sum();
        let n = tracks.len() as f64;
        let recognized = recognized as f64;
        match self.release.track_count {
            Some(c) if c as f64 == n => score += 0.5 * recognized,
            Some(c) => score -= (c as f64 - n).abs().min(recognized) * 0.1,
            None => {}
        }
        let album = consensus(tracks, "album").map(title_key);
        if album.is_some() && album == self.release.title.as_deref().map(title_key) {
            score += 0.2 * recognized;
        }
        let year_now = consensus(tracks, "date").and_then(year);
        if year_now.is_some() && year_now == self.release.date.as_ref().and_then(|d| d.year) {
            score += 0.1 * recognized;
        }
        if consensus(tracks, "mb_release_id") == Some(self.release.id.as_str()) {
            score += recognized;
        }
        (score * 1e6).round() as i64
    }

    fn candidate(&self) -> Candidate {
        let r = self.release;
        Candidate {
            id: r.id.clone(),
            title: r.title.clone().unwrap_or_default(),
            artist: self.credit.clone(),
            date: r.date.as_ref().and_then(|d| d.text()),
            country: r.country.clone(),
            format: format_summary(r.mediums.iter().map(|m| m.format.as_deref())),
            track_count: r.track_count,
            matched: self.matched_count() as u32,
        }
    }
}

/// Releases the fingerprints point to, best first, and whether the best
/// one covers enough of the recognized tracks to trust. A recording credited
/// to the track's own artist counts more (see [`SAME_ARTIST`]).
fn audio_candidates(
    tracks: &[Local],
    results: &[Vec<AcoustResult>],
    split: &Splitter,
) -> (Vec<Candidate>, bool) {
    let own: Vec<Vec<String>> = tracks.iter().map(|t| own_artists(t, split)).collect();
    let printed = |artists: &[mb::AcoustArtist]| -> String {
        artists
            .iter()
            .map(|a| format!("{}{}", a.name, a.joinphrase))
            .collect()
    };
    // Tracks AcoustID linked to recordings, as identify counts them.
    let recognized = results
        .iter()
        .filter(|r| r.iter().any(|x| !x.recordings.is_empty()))
        .count();
    let mut tallies: HashMap<&str, Tally> = HashMap::new();
    for (i, found) in results.iter().enumerate() {
        for result in found {
            for rec in &result.recordings {
                let credit = printed(&rec.artists);
                let names =
                    credited_names(rec.artists.iter().map(|a| a.name.as_str()), &credit, split);
                let same = own.get(i).is_some_and(|own| credited_to(own, &names));
                for release in &rec.releases {
                    let tally = tallies.entry(release.id.as_str()).or_insert(Tally {
                        release,
                        scores: HashMap::new(),
                        credit: None,
                        slots: HashSet::new(),
                    });
                    let mut had_pos = false;
                    for (m_idx, medium) in release.mediums.iter().enumerate() {
                        let disc = medium.position.unwrap_or(m_idx as u32 + 1);
                        for track in &medium.tracks {
                            if let Some(pos) = track.position {
                                tally.slots.insert(ReleaseSlot::Position(disc, pos));
                                had_pos = true;
                            }
                        }
                    }
                    if !had_pos {
                        tally.slots.insert(ReleaseSlot::Recording(rec.id.as_str()));
                    }
                    // The release's own artists when AcoustID gives them (a
                    // compilation's), else its recording's.
                    let label = if release.artists.is_empty() {
                        credit.clone()
                    } else {
                        printed(&release.artists)
                    };
                    if tally.credit.is_none() && !label.is_empty() {
                        tally.credit = Some(label);
                    }
                    let best = tally.scores.entry(i).or_default();
                    *best = best.max(result.score + if same { SAME_ARTIST } else { 0.0 });
                }
            }
        }
    }
    let mut ranked: Vec<(i64, &Tally)> = tallies
        .values()
        .map(|t| (t.rank(tracks, recognized), t))
        .collect();
    ranked.sort_by(|a, b| {
        b.0.cmp(&a.0)
            // Equal releases: the earliest dated one (undated ones are often
            // transliterated pseudo-releases), then a stable order.
            .then_with(|| {
                let date = |t: &Tally| {
                    let d = t.release.date.as_ref().and_then(|d| d.text());
                    (d.is_none(), d)
                };
                date(a.1).cmp(&date(b.1))
            })
            .then_with(|| a.1.release.id.cmp(&b.1.release.id))
    });
    // Trust an audio candidate only when it covers at least half of recognized
    // tracks and either covers at least half of the album or is corroborated
    // by at least two distinct tracks (a single shared track on a 3+ track
    // album can easily belong to an unrelated solo album or compilation).
    let trusted = ranked.first().is_some_and(|(_, t)| {
        let matched = t.matched_count();
        matched > 0 && matched * 2 >= recognized && (matched * 2 >= tracks.len() || matched >= 2)
    });
    let candidates = ranked
        .into_iter()
        .take(MAX_CANDIDATES)
        .map(|(_, t)| t.candidate())
        .collect();
    (candidates, trusted)
}

/// `v` without the spaces and hyphens codes are often written with.
fn unspaced(v: &str) -> String {
    v.chars().filter(|c| !matches!(c, ' ' | '-')).collect()
}

/// A barcode as MusicBrainz holds it: digits only, 8 (EAN-8) to 14 long.
fn as_barcode(v: &str) -> Option<String> {
    static BARCODE: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[0-9]{8,14}$").unwrap());
    Some(unspaced(v)).filter(|code| BARCODE.is_match(code))
}

/// An ISRC as MusicBrainz holds it, e.g. "JP-U90-26-04206" -> "JPU902604206".
fn as_isrc(v: &str) -> Option<String> {
    static ISRC: LazyLock<Regex> =
        LazyLock::new(|| Regex::new("^[A-Z]{2}[A-Z0-9]{3}[0-9]{7}$").unwrap());
    Some(unspaced(v).to_ascii_uppercase()).filter(|code| ISRC.is_match(code))
}

/// The album's ISRCs, each with the tracks tagged with it.
fn isrcs(tracks: &[Local]) -> BTreeMap<String, Vec<usize>> {
    let mut out: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, t) in tracks.iter().enumerate() {
        if let Some(code) = t.values.get("isrc").and_then(|v| as_isrc(v)) {
            out.entry(code).or_default().push(i);
        }
    }
    out
}

/// What searching MusicBrainz by the album's tags found, and how.
struct Searched {
    /// Barcode, Isrc or Tags.
    method: Method,
    /// Best first, each with a score out of 100 (100: an exact match).
    found: Vec<(u32, Candidate)>,
}

/// A release as listed: as a search found it, or as fetched.
fn candidate(r: &Release) -> Candidate {
    Candidate {
        id: r.id.clone(),
        title: r.title.clone(),
        artist: Some(mb::credit_name(&r.artist_credit)).filter(|a| !a.is_empty()),
        date: r.date.clone().filter(|d| !d.is_empty()),
        country: r.country.clone(),
        format: format_summary(r.media.iter().map(|m| m.format.as_deref())),
        track_count: r
            .track_count
            .or_else(|| Some(r.media.iter().map(Medium::size).sum())),
        matched: 0,
    }
}

/// Releases found with a score each, best first for `tracks`: by the score
/// plus a bonus for the album's number of tracks and one for its year.
/// Ties keep their order.
fn rank_found(
    tracks: &[Local],
    found: impl IntoIterator<Item = (u32, Release)>,
) -> Vec<(u32, Candidate)> {
    let n = tracks.len() as u32;
    let year_now = consensus(tracks, "date").and_then(year);
    let mut ranked: Vec<(i64, (u32, Candidate))> = found
        .into_iter()
        .map(|(score, r)| {
            let mut rank = i64::from(score);
            if r.track_count == Some(n) {
                rank += 50;
            }
            if year_now.is_some() && r.date.as_deref().and_then(year) == year_now {
                rank += 10;
            }
            (rank, (score, candidate(&r)))
        })
        .collect();
    ranked.sort_by_key(|a| std::cmp::Reverse(a.0));
    ranked.into_iter().map(|(_, c)| c).collect()
}

/// Search results MusicBrainz scored well enough, ranked.
fn well_matched(tracks: &[Local], found: Vec<Release>) -> Vec<(u32, Candidate)> {
    let scored = found
        .into_iter()
        .map(|r| (r.score.unwrap_or(0), r))
        .filter(|(score, _)| *score >= MIN_SEARCH_SCORE);
    rank_found(tracks, scored)
}

/// The releases `found` recordings are on, scored by the share of the
/// album's ISRCs each holds (100: all of them). One that holds under half
/// is likely a compilation, and is left out.
fn isrc_candidates(
    tracks: &[Local],
    isrcs: &BTreeMap<String, Vec<usize>>,
    found: Vec<mb::FoundRecording>,
) -> Vec<(u32, Candidate)> {
    let tagged: HashSet<usize> = isrcs.values().flatten().copied().collect();
    let mut on: BTreeMap<String, (Release, HashSet<usize>)> = BTreeMap::new();
    for recording in found {
        let held: Vec<usize> = recording
            .isrcs
            .iter()
            .filter_map(|code| isrcs.get(&code.to_ascii_uppercase()))
            .flatten()
            .copied()
            .collect();
        if held.is_empty() {
            continue;
        }
        for release in recording.releases {
            let (_, held_by) = on
                .entry(release.id.clone())
                .or_insert_with(|| (release, HashSet::new()));
            held_by.extend(&held);
        }
    }
    let mut scored: Vec<(u32, Release)> = on
        .into_values()
        .map(|(r, held)| ((held.len() * 100 / tagged.len().max(1)) as u32, r))
        .filter(|(share, _)| *share >= 50)
        .collect();
    // Equal ones: the album's title first, then the earliest dated, as
    // originals come before reissues.
    let album = consensus(tracks, "album")
        .map(title_key)
        .filter(|t| !t.is_empty());
    scored.sort_by_cached_key(|(_, r)| {
        let titled = album.as_ref().is_some_and(|a| *a == title_key(&r.title));
        let date = r.date.clone().filter(|d| !d.is_empty());
        (!titled, date.is_none(), date)
    });
    let mut ranked = rank_found(tracks, scored);
    // How many of the recordings it holds comes before how it's laid out: a
    // compilation of the album's length holding a few of them isn't it.
    ranked.sort_by_key(|(share, _)| std::cmp::Reverse(*share));
    ranked
}

/// Whether MusicBrainz knows `artist` as `name`: by its name, sort name
/// ("Ushio, Reira") or an alias, ignoring case and punctuation.
fn known_as(artist: &mb::FoundArtist, name: &str) -> bool {
    let key = title_key(name);
    !key.is_empty()
        && std::iter::once(artist.name.as_str())
            .chain(artist.sort_name.as_deref())
            .chain(artist.aliases.iter().map(|a| a.name.as_str()))
            .any(|n| title_key(n) == key)
}

/// Releases found by searching MusicBrainz with the album's tags, best
/// first. A barcode names the release and ISRCs its recordings, so either
/// can settle it; otherwise it's searched for by title and artist.
fn tag_candidates(
    client: mb::Client,
    tracks: &[Local],
    barcode: Option<&str>,
    split: &Splitter,
) -> Result<mb::Answer<Searched>> {
    let mut saved = None;
    let done = |method, found, saved| {
        Ok(mb::Answer {
            value: Searched { method, found },
            saved,
        })
    };
    if let Some(code) = barcode {
        let res = client.search_barcode(code)?;
        saved = oldest(saved, res.saved);
        let found = well_matched(tracks, res.value);
        if !found.is_empty() {
            return done(Method::Barcode, found, saved);
        }
    }
    // The first few place an album; releases are scored by those sent.
    let isrcs: BTreeMap<String, Vec<usize>> = isrcs(tracks).into_iter().take(MAX_ISRCS).collect();
    if !isrcs.is_empty() {
        let codes: Vec<&str> = isrcs.keys().map(String::as_str).collect();
        let res = client.search_isrcs(&codes)?;
        saved = oldest(saved, res.saved);
        let found = isrc_candidates(tracks, &isrcs, res.value);
        if !found.is_empty() {
            return done(Method::Isrc, found, saved);
        }
    }
    let mut found = Vec::new();
    if let Some(album) = consensus(tracks, "album") {
        let artist = consensus(tracks, "album_artist").or_else(|| consensus(tracks, "artist"));
        let search = client.search_releases(album, artist)?;
        saved = oldest(saved, search.saved);
        found = well_matched(tracks, search.value);
        if let (true, Some(artist)) = (found.is_empty(), artist) {
            // That matched artists by name, so "Ushio Reira" missed 汐れいら, whose
            // sort name it is. Look each artist of the credit up by sort name and
            // alias too, and search by their ids.
            let parts = split.parts("artist", artist);
            let compound = parts.len() > 1;
            let queries: Vec<&str> = if compound {
                parts
                    .iter()
                    .map(String::as_str)
                    .filter(|p| !p.trim().is_empty() && !various(p))
                    .take(4)
                    .collect()
            } else {
                vec![artist]
            };
            let mut alias_ids: Vec<String> = Vec::new();
            let mut all_ids: Vec<String> = Vec::new();
            for query in queries {
                let artists = client.search_artists(query)?;
                saved = oldest(saved, artists.saved);
                for a in artists.value {
                    if !known_as(&a, query) || !mb::is_mbid(&a.id) || all_ids.contains(&a.id) {
                        continue;
                    }
                    // The first search already matched a lone artist by name.
                    if compound || title_key(&a.name) != title_key(query) {
                        alias_ids.push(a.id.clone());
                    }
                    all_ids.push(a.id);
                }
            }
            if !alias_ids.is_empty() {
                let search = client.search_releases_by(album, &alias_ids)?;
                saved = oldest(saved, search.saved);
                found = well_matched(tracks, search.value);
            }
            // Nearly any words match some Various Artists compilation.
            all_ids.retain(|id| id != mb::VARIOUS_ARTISTS);
            if found.is_empty() && !all_ids.is_empty() {
                let mut search = client.search_releases_by_terms(album, &all_ids)?;
                saved = oldest(saved, search.saved);
                // One shared word is enough to be returned, so keep only titles
                // whose words are a subset of the album's or vice versa.
                let ours = title_words(album);
                search.value.retain(|r| {
                    let theirs = title_words(&r.title);
                    !theirs.is_empty() && (theirs.is_subset(&ours) || ours.is_subset(&theirs))
                });
                found = well_matched(tracks, search.value);
                // Not an exact match, so trusted fingerprints stay ahead of it.
                for (score, _) in &mut found {
                    *score = (*score).min(99);
                }
            }
        }
    }
    done(Method::Tags, found, saved)
}

/// Read, fingerprint and look up `album_id`, and pick the release that fits
/// best, for [`suggest`] to suggest tags from. `key` is the AcoustID API key;
/// without it (or fpcalc) the album is matched by its tags alone. Lookups made
/// before are answered from `client`'s cache unless it asks for fresh ones.
pub fn identify(
    lib: &Library,
    client: mb::Client,
    album_id: &str,
    key: Option<&str>,
    split: &Splitter,
    step: &(dyn Fn(Step) + Sync),
) -> Result<Evidence> {
    let detail = lib.album(album_id)?.ok_or(Error::NotFound)?;
    let n = detail.tracks.len() as u32;
    step(Step::new(Stage::Reading, 0, n));
    let inbox = lib.inbox_setup()?;
    let read = import::read_album(lib, &detail, &inbox.autofill, false, split)?;
    let mut tracks: Vec<Local> = detail
        .tracks
        .iter()
        .zip(&read)
        .map(|(t, r)| Local {
            id: t.id,
            disc: r.values.get("disc_number").and_then(|v| number(v)),
            track: r.values.get("track_number").and_then(|v| number(v)),
            values: r.values.clone(),
            tag_type: r.tag_type,
            recordings: Vec::new(),
        })
        .collect();

    let mut notes = Vec::new();
    let mut saved = None;
    let mut fingerprinted = 0;
    let mut results: Vec<Vec<AcoustResult>> = vec![Vec::new(); tracks.len()];
    match (key, fpcalc_version()) {
        (Some(key), Some(_)) => {
            let done = AtomicU32::new(0);
            step(Step::new(Stage::Fingerprinting, 0, n));
            let prints: Vec<Option<Fingerprint>> = read
                .par_iter()
                .map(|t| {
                    let print = fingerprint(&t.path)
                        .inspect_err(|e| tracing::warn!("fingerprint: {e}"))
                        .ok();
                    step(Step::new(Stage::Fingerprinting, done.fetch_add(1, Ordering::Relaxed) + 1, n));
                    print
                })
                .collect();
            let sent: Vec<(usize, u32, &str)> = prints
                .iter()
                .enumerate()
                .filter_map(|(i, p)| {
                    let p = p.as_ref()?;
                    Some((i, p.duration.round() as u32, p.fingerprint.as_str()))
                })
                .collect();
            fingerprinted = sent.len() as u32;
            if sent.len() < tracks.len() {
                notes.push(format!(
                    "fpcalc couldn't read {} of {} tracks.",
                    tracks.len() - sent.len(),
                    tracks.len()
                ));
            }
            step(Step::new(Stage::Acoustid, 0, fingerprinted));
            let prints: Vec<(u32, &str)> = sent.iter().map(|(_, d, f)| (*d, *f)).collect();
            let found = client.lookup(key, &prints)?;
            saved = found.saved;
            for ((i, _, _), mut found) in sent.iter().zip(found.value) {
                found.retain(|r| r.score >= MIN_SCORE);
                results[*i] = found;
            }
        }
        (None, _) => notes.push(
            "No AcoustID API key is configured, so the album was matched by tags. Add an API key in Inbox setup to match by audio.".into(),
        ),
        (_, None) => notes.push(
            "fpcalc (Chromaprint) isn't installed, so the album was matched by tags.".into(),
        ),
    }
    for (track, found) in tracks.iter_mut().zip(&results) {
        for result in found {
            for rec in &result.recordings {
                track
                    .recordings
                    .push((rec.id.clone(), result.id.clone(), result.score));
            }
        }
    }
    let recognized = tracks.iter().filter(|t| !t.recordings.is_empty()).count() as u32;

    let (audio, trusted) = audio_candidates(&tracks, &results, split);
    let complete = |c: &Candidate| c.track_count == Some(n);
    let mut method = Method::Acoustid;
    let mut candidates = audio;
    // A search by title helps when the fingerprints don't settle it, or
    // point to a release with other tracks too (a box set, a compilation).
    if !trusted || !candidates.first().is_some_and(complete) {
        step(Step::new(Stage::Searching, 0, 1));
        // The barcode, or the UPC some stores tag files with instead.
        let barcode = consensus(&tracks, "barcode")
            .and_then(as_barcode)
            .or_else(|| {
                read.first()
                    .and_then(|t| tags::upc(&t.path))
                    .as_deref()
                    .and_then(as_barcode)
            });
        if recognized == 0
            && barcode.is_none()
            && isrcs(&tracks).is_empty()
            && consensus(&tracks, "album").is_none()
        {
            notes.push("Album has no title, barcode, or ISRCs to search MusicBrainz.".into());
        }
        let search = match tag_candidates(client, &tracks, barcode.as_deref(), split) {
            Ok(search) => Some(search),
            // Trusted fingerprints settle it; this search only looks for a
            // release with just the album's tracks, so failing leaves theirs.
            Err(e) if trusted => {
                tracing::warn!("search: {e}");
                notes.push("MusicBrainz search failed, so suggestions are based on audio fingerprints only.".into());
                None
            }
            Err(e) => return Err(e),
        };
        if let Some(search) = search {
            saved = oldest(saved, search.saved);
            let Searched {
                method: found_by,
                found: tagged,
            } = search.value;
            let exact = tagged
                .iter()
                .position(|(score, c)| *score == 100 && complete(c));
            if !trusted && !tagged.is_empty() {
                method = found_by;
                let audio = std::mem::take(&mut candidates);
                candidates = tagged.into_iter().map(|(_, c)| c).chain(audio).collect();
            } else if let Some(i) = exact {
                let bigger = candidates
                    .first()
                    .map(|c| c.title.clone())
                    .unwrap_or_default();
                let why = match found_by {
                    Method::Barcode => "matches the album's barcode and track count",
                    Method::Isrc => "matches the album's ISRCs and track count",
                    _ => "matches the album's title, artist, and track count",
                };
                notes.push(format!(
                    "These tracks also appear on \"{bigger}\" (a larger release), but this release {why}."
                ));
                method = found_by;
                let mut tagged: Vec<Candidate> = tagged.into_iter().map(|(_, c)| c).collect();
                let picked = tagged.remove(i);
                let audio = std::mem::take(&mut candidates);
                candidates = std::iter::once(picked).chain(audio).chain(tagged).collect();
            } else {
                candidates.extend(tagged.into_iter().map(|(_, c)| c));
            }
        }
    }
    if candidates.is_empty() && recognized > 0 {
        notes.push(
            "AcoustID recognized these tracks, but they aren't linked to any release.".into(),
        );
    }
    let mut seen = HashSet::new();
    candidates.retain(|c| seen.insert(c.id.clone()));
    candidates.truncate(MAX_CANDIDATES);

    let auto_release = candidates
        .first()
        .filter(|best| should_auto_select(&tracks, method, trusted, best))
        .map(|best| best.id.clone());

    let mut evidence = Evidence {
        tracks,
        candidates,
        auto_release,
        swapped: None,
        method,
        fingerprinted,
        recognized,
        notes,
        fresh: client.fresh,
        saved,
        releases: Mutex::default(),
    };
    step(Step::new(Stage::Release, 0, 1));
    evidence.prefer_official(client.cache)?;
    Ok(evidence)
}

/// Whether the top candidate is strong enough to auto-select without asking the
/// user to choose it first.
fn should_auto_select(tracks: &[Local], method: Method, trusted: bool, best: &Candidate) -> bool {
    if method != Method::Acoustid || trusted {
        return true;
    }
    if consensus(tracks, "mb_release_id") == Some(best.id.as_str()) {
        return true;
    }
    consensus(tracks, "album")
        .map(title_key)
        .is_some_and(|a| !a.is_empty() && a == title_key(&best.title))
}

/// Suggest tags from release `release_id`; `chosen` when picked by hand.
/// With `romanize`, titles and names that don't sort A–Z are suggested in
/// Latin script where MusicBrainz has them, written as its options say.
/// Tags with several values have them joined by `split`'s separator, and
/// names are split at its phrases (on the album's side too). Releases are
/// fetched as `identify` fetched the evidence: from `cache` where they were
/// fetched before, unless it asked the services again.
pub fn suggest(
    evidence: &Evidence,
    cache: &LookupCache,
    release_id: &str,
    chosen: bool,
    romanize: Option<romanize::Options>,
    split: &Splitter,
    step: &(dyn Fn(Step) + Sync),
) -> Result<Identification> {
    step(Step::new(Stage::Release, 0, 1));
    let found = evidence.release(cache, release_id)?;
    let release = found.value;
    let mut saved = oldest(evidence.saved, found.saved);
    let (shown, romanization) = if !romanize::needs_romanizing(&release) {
        (None, None)
    } else if let Some(options) = romanize {
        step(Step::new(Stage::Romanizing, 0, 1));
        let list = evidence.tracklist(cache, &release).map(|list| {
            saved = oldest(saved, list.saved);
            list.value
        });
        let (romanized, left) = romanize::romanize(&release, list.as_deref(), options);
        let note = Romanization {
            applied: true,
            left,
        };
        (Some(romanized), Some(note))
    } else {
        (None, Some(Romanization::default()))
    };
    let mut candidates = evidence.candidates.clone();
    // The picked release as fetched, and suggested: AcoustID's or a search's
    // copy can be older, or lack something.
    let mut picked = candidate(shown.as_ref().unwrap_or(&release));
    match candidates.iter_mut().find(|c| c.id == release.id) {
        Some(c) => {
            picked.matched = c.matched;
            *c = picked;
        }
        None => candidates.insert(0, picked),
    }
    // Romanized, the other releases listed are too, as far as they share
    // this one's titles and names: they aren't each looked up.
    if let Some(romanized) = &shown {
        let (titles, credits) = readings(&release, romanized);
        for c in candidates.iter_mut().filter(|c| c.id != release.id) {
            if let Some(title) = titles.get(&title_key(&c.title)) {
                c.title = title.clone();
            }
            if let Some(by) = c.artist.as_mut()
                && let Some(credit) = credits.get(&title_key(by))
            {
                *by = credit.clone();
            }
        }
    }
    // Suggestions come from the romanized release when there is one, its
    // titles matched against the original's too.
    let (displayed, original): (&Release, Option<&Release>) = match &shown {
        Some(romanized) => (romanized, Some(&release)),
        None => (&release, None),
    };
    let mapped = map_tracks(&evidence.tracks, displayed, original);
    let other_artist = other_artist(&evidence.tracks, &release, displayed, &mapped, split);
    let mut notes = evidence.notes.clone();
    if !chosen {
        notes.extend(evidence.swapped.clone());
    }
    if let Some(by) = &other_artist {
        let own = consensus(&evidence.tracks, "album_artist")
            .filter(|a| !various(a))
            .or_else(|| consensus(&evidence.tracks, "artist"))
            .map(|own| format!("; album tags list {own}"))
            .unwrap_or_default();
        notes.push(format!(
            "This release credits {by}{own}. Verify it's the right album (not a cover version, for example) before selecting its tags."
        ));
    }
    Ok(Identification {
        method: if chosen {
            Method::Chosen
        } else {
            evidence.method
        },
        release: Some(summary(&release)),
        candidates,
        fingerprinted: evidence.fingerprinted,
        recognized: evidence.recognized,
        tracks: track_suggestions(&evidence.tracks, displayed, original, &mapped, split),
        missing: missing(displayed, &mapped),
        notes,
        romanization,
        saved,
        other_artist,
    })
}

/// The release's artist, when more of the paired tracks disagree with the
/// release's credits (a name, sort name or alias, on the track or the release)
/// than agree. On a compilation, the artist of the first that disagrees. The
/// album's tags can also have the names as `displayed` (romanized) has them.
fn other_artist(
    tracks: &[Local],
    release: &Release,
    displayed: &Release,
    mapped: &[Option<(usize, usize, Via)>],
    split: &Splitter,
) -> Option<String> {
    // "Various Artists" names nobody.
    let names = |credit: &[mb::Credit]| -> Vec<String> {
        let credit: Vec<mb::Credit> = credit
            .iter()
            .filter(|c| c.artist.id != mb::VARIOUS_ARTISTS)
            .cloned()
            .collect();
        let each = credit.iter().flat_map(|c| {
            std::iter::once(&c.name)
                .chain(&c.artist.name)
                .chain(c.artist.aliases.iter().map(|a| &a.name))
                .map(String::as_str)
        });
        let mut names = credited_names(each, &mb::credit_name(&credit), split);
        // Whole: the comma in "Bush, Kate" doesn't part names.
        names.extend(credit.iter().filter_map(|c| c.artist.sort_name.clone()));
        names
    };
    let by_all = [release, displayed]
        .map(|r| names(&r.artist_credit))
        .concat();
    let (mut agreed, mut disagreed) = (0, Vec::new());
    for (track, hit) in tracks.iter().zip(mapped) {
        let Some((m, t, _)) = hit else { continue };
        let on = |r: &Release| names(&r.media[*m].tracks[*t].artist_credit);
        let credited = [by_all.clone(), on(release), on(displayed)].concat();
        let own = own_artists(track, split);
        if own.is_empty() || credited.is_empty() {
            continue;
        }
        if credited_to(&own, &credited) {
            agreed += 1;
        } else {
            disagreed.push(&release.media[*m].tracks[*t].artist_credit);
        }
    }
    let by = if by_all.is_empty() {
        disagreed.first()?
    } else {
        &release.artist_credit
    };
    (disagreed.len() > agreed).then(|| mb::credit_name(by))
}

fn summary(r: &Release) -> ReleaseSummary {
    ReleaseSummary {
        id: r.id.clone(),
        title: r.title.clone(),
        artist: mb::credit_name(&r.artist_credit),
        date: r.date.clone().filter(|d| !d.is_empty()),
        country: r.country.clone(),
        format: format_summary(r.media.iter().map(|m| m.format.as_deref())),
        track_count: r.media.iter().map(Medium::size).sum(),
        disambiguation: r.disambiguation.clone().filter(|d| !d.is_empty()),
        front_art: r.cover_art.as_ref().is_some_and(|c| c.front),
        release_group: r.release_group.as_ref().map(|g| g.id.clone()),
    }
}

/// How the romanized copy of a release writes the titles, and the credits (as
/// printed, and each name alone), it has in another script, by [`title_key`].
/// Of a title with several readings (明日: Ashita, Asu), the first counts.
fn readings(
    release: &Release,
    romanized: &Release,
) -> (HashMap<String, String>, HashMap<String, String>) {
    let add = |map: &mut HashMap<String, String>, from: &str, to: &str| {
        if from != to && !sorts_az(from) {
            map.entry(title_key(from)).or_insert_with(|| to.to_string());
        }
    };
    let (mut titles, mut credits) = (HashMap::new(), HashMap::new());
    let tracks = release
        .media
        .iter()
        .zip(&romanized.media)
        .flat_map(|(m, n)| m.tracks.iter().zip(&n.tracks))
        .map(|(t, u)| ((&t.title, &t.artist_credit), (&u.title, &u.artist_credit)));
    let whole = (
        (&release.title, &release.artist_credit),
        (&romanized.title, &romanized.artist_credit),
    );
    for ((title, credit), (latin_title, latin_credit)) in std::iter::once(whole).chain(tracks) {
        add(&mut titles, title, latin_title);
        add(
            &mut credits,
            &mb::credit_name(credit),
            &mb::credit_name(latin_credit),
        );
        for (c, d) in credit.iter().zip(latin_credit) {
            add(&mut credits, &c.name, &d.name);
        }
    }
    (titles, credits)
}

/// A release's track, as the album's tracks are paired with it.
struct Slot<'a> {
    /// Its medium and place there.
    at: (usize, usize),
    disc: u32,
    number: u32,
    recording: Option<&'a mb::Recording>,
    /// Its title by [`name_key`], and in the original script.
    titles: Vec<String>,
}

/// Pair each local track with a release track: by fingerprint, then by
/// ISRC, then by disc and track number (when the release has as many tracks
/// as the album and the fingerprint/ISRC pairs back the numbering up), then
/// by title. Returns (medium, track, how).
fn map_tracks(
    tracks: &[Local],
    release: &Release,
    original: Option<&Release>,
) -> Vec<Option<(usize, usize, Via)>> {
    let mut slots = Vec::new();
    for (m, medium) in release.media.iter().enumerate() {
        for (t, track) in medium.tracks.iter().enumerate() {
            let both = std::iter::once(release).chain(original);
            slots.push(Slot {
                at: (m, t),
                disc: medium.position.unwrap_or(m as u32 + 1),
                number: track.position.unwrap_or(t as u32 + 1),
                recording: track.recording.as_ref(),
                titles: both
                    .map(|r| name_key(&r.media[m].tracks[t].title))
                    .collect(),
            });
        }
    }
    let of = |key: &str, i: usize| tracks[i].values.get(key).map(String::as_str);
    let titles: Vec<String> = (0..tracks.len())
        .map(|i| name_key(of("title", i).unwrap_or_default()))
        .collect();
    let single = release.media.len() == 1;
    let same_title = |i: usize, s: &Slot| !titles[i].is_empty() && s.titles.contains(&titles[i]);
    let same_number = |i: usize, s: &Slot| tracks[i].track == Some(s.number);
    let same_disc = |i: usize, s: &Slot| single || tracks[i].disc.is_none_or(|d| d == s.disc);
    // A track that names no disc is on the first.
    let same_place =
        |i: usize, s: &Slot| same_number(i, s) && (single || tracks[i].disc.unwrap_or(1) == s.disc);

    // Pairs the tracks and slots still free that `score` says fit. The best
    // go first, so that no track takes another's slot: the same title, then
    // place, disc or number, then a track that fits no other slot, then the
    // higher score.
    let pair = |out: &mut [Option<(usize, Via)>],
                via: Via,
                score: &dyn Fn(usize, &Slot) -> Option<f64>| {
        let mut taken: HashSet<usize> = out.iter().flatten().map(|(p, _)| *p).collect();
        let mut fits = Vec::new();
        for i in (0..tracks.len()).filter(|i| out[*i].is_none()) {
            let free = slots.iter().enumerate().filter(|(p, _)| !taken.contains(p));
            let found: Vec<_> = free
                .filter_map(|(p, s)| Some((p, s, score(i, s)?)))
                .collect();
            for &(p, s, score) in &found {
                let misfit = (
                    !same_title(i, s),
                    !same_place(i, s),
                    !same_disc(i, s),
                    !same_number(i, s),
                    found.len() > 1,
                );
                fits.push((misfit, score, i, p));
            }
        }
        // Stable: equal ones stay in the album's and the release's order.
        fits.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.total_cmp(&a.1)));
        for (_, _, i, p) in fits {
            if out[i].is_none() && taken.insert(p) {
                out[i] = Some((p, via));
            }
        }
    };

    let mut out = vec![None; tracks.len()];
    pair(&mut out, Via::Acoustid, &|i, s| {
        let id = &s.recording?.id;
        let found = tracks[i].recordings.iter().filter(|(r, ..)| r == id);
        found.map(|(.., score)| *score).max_by(f64::total_cmp)
    });
    let isrcs: Vec<Option<String>> = (0..tracks.len())
        .map(|i| of("isrc", i).and_then(as_isrc))
        .collect();
    pair(&mut out, Via::Isrc, &|i, s| {
        let code = isrcs[i].as_ref()?;
        let known = &s.recording?.isrcs;
        known
            .iter()
            .any(|c| c.eq_ignore_ascii_case(code))
            .then_some(1.0)
    });
    // Numbers only mean the same thing when the release is laid out like the
    // album and most of the pairs so far agree with them; otherwise track 3
    // is some other song.
    let (mut agree, mut differ) = (0, 0);
    for (i, (local, hit)) in tracks.iter().zip(&out).enumerate() {
        let Some((p, _)) = hit else { continue };
        if local.track.is_none() && (single || local.disc.is_none()) {
            continue;
        }
        let s = &slots[*p];
        if same_disc(i, s) && (local.track.is_none() || same_number(i, s)) {
            agree += 1;
        } else {
            differ += 1;
        }
    }
    let whole = |m: &Medium| m.size() as usize == m.tracks.len();
    if slots.len() == tracks.len()
        && release.media.iter().all(whole)
        && (differ == 0 || agree > differ)
    {
        pair(&mut out, Via::Position, &|i, s| {
            let placed = same_place(i, s) && (single || tracks[i].disc.is_some());
            placed.then_some(1.0)
        });
    }
    pair(&mut out, Via::Title, &|i, s| {
        same_title(i, s).then_some(1.0)
    });
    out.into_iter()
        .map(|hit| hit.map(|(p, via)| (slots[p].at.0, slots[p].at.1, via)))
        .collect()
}

/// A release track's position as tracks are shown: "3", or "2-3" for disc 2
/// of a release with several.
fn position(multi_disc: bool, disc: u32, track: u32) -> String {
    if multi_disc {
        format!("{disc}-{track}")
    } else {
        track.to_string()
    }
}

/// The release's tracks no track was paired with (`mapped`, as `map_tracks`
/// pairs them), a disc with none paired as one. Nothing when no track was
/// paired: then the release's tracklist says nothing about the album's.
fn missing(release: &Release, mapped: &[Option<(usize, usize, Via)>]) -> Vec<Missing> {
    let taken: HashSet<(usize, usize)> = mapped.iter().flatten().map(|&(m, t, _)| (m, t)).collect();
    let mut missing = Vec::new();
    if taken.is_empty() {
        return missing;
    }
    let multi_disc = release.media.len() > 1;
    for (m, medium) in release.media.iter().enumerate() {
        let disc = medium.position.unwrap_or(m as u32 + 1);
        let none_paired = (0..medium.tracks.len()).all(|t| !taken.contains(&(m, t)));
        if multi_disc && none_paired && medium.size() > 0 {
            missing.push(Missing::Disc {
                disc,
                format: medium.format.clone(),
                title: medium.title.clone().filter(|t| !t.is_empty()),
                tracks: medium.size(),
            });
            continue;
        }
        for (t, track) in medium.tracks.iter().enumerate() {
            if !taken.contains(&(m, t)) {
                missing.push(Missing::Track {
                    position: position(multi_disc, disc, track.position.unwrap_or(t as u32 + 1)),
                    title: track.title.clone(),
                    length_ms: track.length,
                });
            }
        }
    }
    missing
}

/// The values in order, without repeats or blanks, joined by `separator`;
/// None when there are none.
fn joined(values: impl IntoIterator<Item = String>, separator: &str) -> Option<String> {
    let mut seen = Vec::new();
    for v in values {
        let v = v.trim().to_string();
        if !v.is_empty() && !seen.contains(&v) {
            seen.push(v);
        }
    }
    (!seen.is_empty()).then(|| seen.join(separator))
}

/// The tags with a value, trimmed.
fn filled<const N: usize>(
    tags: [(&'static str, Option<String>); N],
) -> Vec<(&'static str, String)> {
    tags.into_iter()
        .filter_map(|(kind, value)| Some((kind, value?.trim().to_string())))
        .filter(|(_, value)| !value.is_empty())
        .collect()
}

/// Values every track of the release shares; several of one kind are
/// joined by `separator`.
fn release_values(r: &Release, separator: &str) -> Vec<(&'static str, String)> {
    let credit = &r.artist_credit;
    let names = credit.iter().map(|c| c.name.clone());
    let ids = credit.iter().map(|c| c.artist.id.clone());
    let various = credit
        .first()
        .is_some_and(|c| c.artist.id == mb::VARIOUS_ARTISTS);
    let group = r.release_group.as_ref();
    let mut genres: Vec<_> = r.genres.iter().collect();
    if genres.is_empty() {
        genres.extend(group.iter().flat_map(|g| &g.genres));
    }
    // The most voted first; ties keep MusicBrainz's order.
    genres.sort_by_key(|g| std::cmp::Reverse(g.count));
    let release_type = group.and_then(|g| {
        let primary = g.primary_type.as_ref()?.to_lowercase();
        let rest = g.secondary_types.iter().map(|t| t.to_lowercase());
        joined(std::iter::once(primary).chain(rest), separator)
    });
    let named =
        |l: &mb::LabelInfo| Some(l.label.as_ref()?.name.clone()).filter(|n| n != "[no label]");
    let label = r
        .label_info
        .iter()
        .find(|l| named(l).is_some() || l.catalog_number.is_some());
    let catalog_number = label
        .and_then(|l| l.catalog_number.clone())
        .filter(|c| !c.eq_ignore_ascii_case("[none]"));
    let text = r.text.as_ref();
    filled([
        ("album", Some(r.title.clone())),
        ("album_artist", Some(mb::credit_name(credit))),
        ("album_artists", joined(names, separator)),
        ("album_artist_sort", Some(mb::credit_sort(credit))),
        ("date", r.date.clone()),
        (
            "original_date",
            group.and_then(|g| g.first_release_date.clone()),
        ),
        (
            "genre",
            joined(genres.iter().map(|g| genre_case(&g.name)), separator),
        ),
        ("label", label.and_then(named)),
        ("catalog_number", catalog_number),
        ("barcode", r.barcode.clone()),
        ("release_country", r.country.clone()),
        ("release_type", release_type),
        (
            "disc_total",
            (!r.media.is_empty()).then(|| r.media.len().to_string()),
        ),
        ("mb_release_id", Some(r.id.clone())),
        ("mb_release_group_id", group.map(|g| g.id.clone())),
        ("mb_release_artist_id", joined(ids, separator)),
        ("compilation", various.then(|| "1".to_string())),
        ("script", text.and_then(|t| t.script.clone())),
        ("language", text.and_then(|t| t.language.clone())),
    ])
}

/// Values for one track of the release; several of one kind are joined by
/// `separator`.
fn track_values(
    r: &Release,
    medium: &Medium,
    track: &mb::Track,
    acoustid: Option<&str>,
    separator: &str,
) -> Vec<(&'static str, String)> {
    let credit = if track.artist_credit.is_empty() {
        &r.artist_credit
    } else {
        &track.artist_credit
    };
    let names = credit.iter().map(|c| c.name.clone());
    let ids = credit.iter().map(|c| c.artist.id.clone());
    // "[unknown]" is MusicBrainz's placeholder for a title it doesn't know:
    // the file's own stays. ("[untitled]" is a track released without one.)
    let known = !track.title.trim().eq_ignore_ascii_case("[unknown]");
    let total = medium.track_count.unwrap_or(medium.tracks.len() as u32);
    let recording = track.recording.as_ref();
    filled([
        ("title", known.then(|| track.title.clone())),
        ("artist", Some(mb::credit_name(credit))),
        ("artists", joined(names, separator)),
        ("artist_sort", Some(mb::credit_sort(credit))),
        ("track_number", track.position.map(|p| p.to_string())),
        ("track_total", Some(total.to_string())),
        ("disc_number", medium.position.map(|p| p.to_string())),
        ("media", medium.format.clone()),
        ("disc_subtitle", medium.title.clone()),
        ("mb_track_id", Some(track.id.clone())),
        ("mb_recording_id", recording.map(|r| r.id.clone())),
        ("mb_artist_id", joined(ids, separator)),
        ("isrc", recording.and_then(|r| r.isrcs.first().cloned())),
        ("acoustid", acoustid.map(str::to_string)),
    ])
}

/// Suggestions from `release`, its tracks paired with `tracks` as `map_tracks`
/// pairs them.
#[cfg(test)]
fn suggestions(
    tracks: &[Local],
    release: &Release,
    original: Option<&Release>,
    split: &Splitter,
) -> Vec<TrackSuggestions> {
    let mapped = map_tracks(tracks, release, original);
    track_suggestions(tracks, release, original, &mapped, split)
}

/// Suggestions from `release`, its tracks paired with `tracks` as `mapped`
/// says. When it's a romanization of `original`, suggestions say what they
/// romanize, and never trade a tag that sorts A–Z for one that doesn't.
fn track_suggestions(
    tracks: &[Local],
    release: &Release,
    original: Option<&Release>,
    mapped: &[Option<(usize, usize, Via)>],
    split: &Splitter,
) -> Vec<TrackSuggestions> {
    let separator = split.separator();
    let shared = release_values(release, separator);
    let shared_original = original
        .map(|o| release_values(o, separator))
        .unwrap_or_default();
    let multi_disc = release.media.len() > 1;
    tracks
        .iter()
        .zip(mapped.iter().copied())
        .map(|(local, mapped)| {
            let mut values = shared.clone();
            let mut originals = shared_original.clone();
            let mut position = None;
            if let Some((m, t, _)) = mapped {
                let medium = &release.media[m];
                let track = &medium.tracks[t];
                let recording = track.recording.as_ref().map(|r| r.id.as_str());
                // The AcoustID id of the fingerprint match for this recording.
                let acoustid = local
                    .recordings
                    .iter()
                    .filter(|(rec, _, _)| Some(rec.as_str()) == recording)
                    .max_by(|a, b| a.2.total_cmp(&b.2))
                    .map(|(_, id, _)| id.as_str());
                values.extend(track_values(release, medium, track, acoustid, separator));
                if let Some(o) = original {
                    let medium = &o.media[m];
                    let track = &medium.tracks[t];
                    originals.extend(track_values(o, medium, track, acoustid, separator));
                }
                position = Some(self::position(
                    multi_disc,
                    medium.position.unwrap_or(m as u32 + 1),
                    track.position.unwrap_or(t as u32 + 1),
                ));
            }
            // Names split at Library setup's phrases, as the import splits
            // them: on both sides, so a credit that only differs by its
            // "feat." isn't suggested.
            for (kind, value) in values.iter_mut().chain(originals.iter_mut()) {
                if let Some(v) = split.rewrite(kind, value.as_str()) {
                    *value = v;
                }
            }
            let mut ours = local.values.clone();
            split.rewrite_all(&mut ours);
            let before_for = |kind: &str, value: &str| {
                originals
                    .iter()
                    .find(|(k, _)| *k == kind)
                    .map(|(_, v)| v.as_str())
                    .filter(|v| *v != value)
            };
            let is_romanized = |current: &str, before: Option<&str>| {
                before
                    .is_some_and(|o| !title_key(o).is_empty() && title_key(current) == title_key(o))
            };
            // A sort name sorts its artist: when the track's artist differs
            // from MusicBrainz (and isn't just being romanized), mark the sort
            // name as following that artist change rather than dropping it so
            // the UI doesn't auto-tick it on its own, yet applies it if the
            // user accepts MusicBrainz's artist. If the differing parent artist
            // isn't suggested at all (e.g. kept in Latin over non-Latin), the
            // sort name is dropped too.
            let disagrees = |parent: &str| {
                let current = ours.get(parent).filter(|v| !v.trim().is_empty());
                let theirs = values.iter().find(|(k, _)| *k == parent).map(|(_, v)| v);
                match (current, theirs) {
                    (Some(current), Some(theirs)) => {
                        differs(parent, current, theirs)
                            && !is_romanized(current, before_for(parent, theirs))
                    }
                    _ => false,
                }
            };
            let deferred_sort: Vec<(&str, &str)> = [
                ("artist", "artist_sort"),
                ("album_artist", "album_artist_sort"),
            ]
            .into_iter()
            .filter(|(parent, _)| disagrees(parent))
            .collect();
            let mut suggestions: Vec<Suggestion> = values
                .into_iter()
                // A substitution can make a value the import would refuse.
                .filter(|(kind, value)| {
                    tags::can_store(local.tag_type, kind, &[])
                        && tags::validate_kind(kind, value).is_ok()
                })
                .filter_map(|(kind, value)| {
                    let current = ours.get(kind).filter(|v| !v.trim().is_empty());
                    let before = before_for(kind, &value).map(str::to_string);
                    // The tag is MusicBrainz's original-script value, give or
                    // take case, spacing and punctuation.
                    let romanizes = current.is_some_and(|c| is_romanized(c, before.as_deref()));
                    let follows_artist = deferred_sort.iter().any(|(_, sort)| *sort == kind);
                    let suggestion = Suggestion {
                        kind,
                        current: current.cloned(),
                        value,
                        original: before,
                        romanizes,
                        follows_artist,
                    };
                    match current {
                        None => Some(suggestion),
                        // Preferring Latin script: keep a tag that sorts A–Z
                        // over one MusicBrainz only has in another script.
                        Some(c)
                            if original.is_some()
                                && sorts_az(c)
                                && !sorts_az(&suggestion.value) =>
                        {
                            None
                        }
                        Some(c)
                            if !FILL_ONLY.contains(&kind)
                                && differs(kind, c, &suggestion.value) =>
                        {
                            Some(suggestion)
                        }
                        Some(_) => None,
                    }
                })
                .collect();
            if !deferred_sort.is_empty() {
                let emitted: HashSet<&str> = suggestions.iter().map(|s| s.kind).collect();
                suggestions.retain(|s| {
                    !s.follows_artist
                        || deferred_sort
                            .iter()
                            .any(|(parent, sort)| *sort == s.kind && emitted.contains(parent))
                });
            }
            TrackSuggestions {
                id: local.id,
                via: mapped.map(|(_, _, via)| via),
                position,
                suggestions,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn local(id: i64, values: &[(&str, &str)]) -> Local {
        let values: HashMap<String, String> = values
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        Local {
            id,
            disc: values.get("disc_number").and_then(|v| number(v)),
            track: values.get("track_number").and_then(|v| number(v)),
            values,
            tag_type: TagType::VorbisComments,
            recordings: Vec::new(),
        }
    }

    /// Tracks numbered from 1 with these titles, each with the tags `shared`.
    fn album(titles: &[&str], shared: &[(&str, &str)]) -> Vec<Local> {
        let track = |(title, n): (&&str, i64)| {
            let number = n.to_string();
            let own = [("title", *title), ("track_number", number.as_str())];
            local(n, &[&own, shared].concat())
        };
        titles.iter().zip(1..).map(track).collect()
    }

    /// `track` with the recordings AcoustID found, each with its score.
    fn heard(mut track: Local, recordings: &[(&str, f64)]) -> Local {
        for (id, score) in recordings {
            let found = (id.to_string(), format!("acoustid-{id}"), *score);
            track.recordings.push(found);
        }
        track
    }

    /// Save the answer to a search for `entity`s.
    fn save(cache: &LookupCache, entity: &str, query: &str, found: serde_json::Value) {
        let body = json!({(format!("{entity}s")): found}).to_string();
        mb::save_search(cache, entity, query, &body);
    }

    /// What's asked for to find `album` by `artist`, an artist by a name, and
    /// a title by the artists `ids`.
    fn by_title(album: &str, artist: &str) -> String {
        format!(r#"release:"{album}" AND (artist:"{artist}" OR artistname:"{artist}")"#)
    }
    fn by_name(name: &str) -> String {
        format!(r#"artist:"{name}" OR sortname:"{name}" OR alias:"{name}""#)
    }
    fn by_ids(title: &str, ids: &[&str]) -> String {
        let ids = ids.join(r#"" OR ""#);
        format!(r#"release:{title} AND arid:("{ids}")"#)
    }

    /// How the album's tags find releases, and each one's score and title.
    /// Only saved searches are answered: one that isn't fails.
    fn search(
        cache: &LookupCache,
        tracks: &[Local],
        barcode: Option<&str>,
        split: &Splitter,
    ) -> Result<(Method, Vec<String>)> {
        let client = mb::Client {
            cache,
            fresh: false,
        };
        let answer = tag_candidates(client, tracks, barcode, split)?;
        assert!(answer.saved.is_some());
        let found = answer.value.found.iter();
        let found = found.map(|(score, c)| {
            assert_eq!(c.id, format!("release-{}", c.title));
            format!("{score} {}", c.title)
        });
        Ok((answer.value.method, found.collect()))
    }

    /// A release by 汐れいら as a search finds it.
    fn found(title: &str, score: u32, tracks: u32, date: &str) -> serde_json::Value {
        json!({"id": format!("release-{title}"), "title": title, "score": score, "track-count": tracks, "date": date,
            "artist-credit": [{"name": "汐れいら", "artist": {"id": REIRA, "sort-name": "Ushio Reira"}}]})
    }

    const REIRA: &str = "c9c4b066-7ac7-455a-aff5-b4684f769876";

    #[test]
    fn barcodes_and_isrcs_are_read_as_musicbrainz_holds_them() {
        assert_eq!(
            as_barcode(" 4547-3668-60535 ").as_deref(),
            Some("4547366860535")
        );
        assert_eq!(as_barcode("1234567"), None);
        assert_eq!(as_barcode("45473668605x5"), None);
        assert_eq!(as_isrc("jp-u90-26-04206").as_deref(), Some("JPU902604206"));
        assert_eq!(as_isrc("JPU90260420"), None);
        assert_eq!(as_isrc("1PU902604206"), None);
    }

    #[test]
    fn a_barcode_settles_it_without_searching_by_title() {
        let cache = LookupCache::in_memory();
        let clover = [("album", "Clover"), ("artist", "Ushio Reira")];
        let tracks = [local(1, &clover), local(2, &clover)];
        let search = |code| search(&cache, &tracks, Some(code), &Splitter::default()).unwrap();
        // A 12-digit UPC is asked for as the EAN too. Searching by title would
        // fail: nothing is saved for it.
        let both = json!([
            found("Clover (CD)", 100, 3, "2026-09-02"),
            found("Clover", 100, 2, "2026-08-29"),
        ]);
        let query = "barcode:(454736682783 OR 0454736682783)";
        save(&cache, "release", query, both);
        // The one with the album's two tracks first.
        let expected = ["100 Clover", "100 Clover (CD)"].map(String::from);
        assert_eq!(search("454736682783"), (Method::Barcode, expected.into()));

        // A 13-digit EAN with a leading 0 is asked for as the UPC too. A
        // release with fewer tracks than the album settles it as well.
        let single = json!([found("Clover (Single)", 100, 1, "2026-07-11")]);
        let query = "barcode:(0454736682783 OR 454736682783)";
        save(&cache, "release", query, single);
        let expected = vec!["100 Clover (Single)".into()];
        assert_eq!(search("0454736682783"), (Method::Barcode, expected));
    }

    // A failed search says nothing about what's on MusicBrainz: going on to
    // the next one could pick another edition without a word.
    // Bugs caught: 0, False positives: 0
    #[test]
    fn a_failed_search_is_an_error_not_a_worse_match() {
        let cache = LookupCache::in_memory();
        let tags = [
            ("album", "Clover"),
            ("artist", "Ushio Reira"),
            ("isrc", "JPU902604206"),
        ];
        let tracks = [local(1, &tags)];
        // What isn't saved fails.
        let search = || {
            search(&cache, &tracks, Some("4547366860535"), &Splitter::default())
                .map(|(_, found)| found.len())
                .map_err(|e| e.to_string())
        };
        let title = by_title("Clover", "Ushio Reira");
        let poor = json!([found("Field", 40, 1, "")]);
        let good = json!([found("Clover", 100, 1, "2026-08-29")]);
        save(&cache, "release", &title, good);
        assert!(search().unwrap_err().contains("barcode:"));
        save(&cache, "release", "barcode:(4547366860535)", poor.clone());
        assert!(search().unwrap_err().contains("isrc:"));
        save(&cache, "recording", "isrc:(JPU902604206)", json!([{}]));
        assert_eq!(search(), Ok(1));
        // Nothing good by title: the artist is looked up.
        save(&cache, "release", &title, poor);
        assert!(search().unwrap_err().contains("sortname:"));
        let reira = json!([{"id": REIRA, "name": "汐れいら", "sort-name": "Ushio Reira"}]);
        save(&cache, "artist", &by_name("Ushio Reira"), reira);
        assert!(search().unwrap_err().contains("arid:"));
    }

    #[test]
    fn isrcs_find_the_release_holding_most_of_the_tracks() {
        let cache = LookupCache::in_memory();
        let deluxe = found("Messiah (Deluxe)", 100, 5, "2026-01-07");
        let best = found("Best", 100, 4, "2027-01-01");
        let original = found("メシア", 100, 4, "2026-01-07");
        let english = found("メシア (English)", 100, 4, "2027-06-01");
        let single = found("Single", 100, 1, "2025-12-01");
        let all = json!([deluxe, best, original, english]);
        let recordings = json!([
            {"isrcs": ["JPB602601761"], "releases": all},
            {"isrcs": ["JPB602601762"], "releases": all},
            {"isrcs": ["JPB602601763", "USXX00000001"], "releases": all},
            {"isrcs": ["JPB602601764"], "releases": [deluxe, original, english, single]},
        ]);
        let query = "isrc:(JPB602601761 OR JPB602601762 OR JPB602601763 OR JPB602601764)";
        save(&cache, "recording", query, recordings);
        let isrc = |i| format!("jp-b60-26-0176{i}");
        let tracks: Vec<Local> = (1..=4)
            .map(|i| local(i, &[("album", "メシア (English)"), ("isrc", &isrc(i))]))
            .collect();
        // Every recording first, even on a release with a fifth track, and
        // ahead of a compilation of the album's length holding three. The
        // single holding one is left out. Of
        // equal ones, the album's title comes before the earlier release.
        let expected = [
            "100 メシア (English)",
            "100 メシア",
            "100 Messiah (Deluxe)",
            "75 Best",
        ];
        assert_eq!(
            search(&cache, &tracks, None, &Splitter::default()).unwrap(),
            (Method::Isrc, expected.map(String::from).into())
        );
    }

    // A release holding under half of the album's ISRCs is likely a
    // compilation: it isn't listed, let alone picked.
    // Bugs caught: 0, False positives: 1
    #[test]
    fn a_few_isrcs_leave_the_title_search_to_decide() {
        let cache = LookupCache::in_memory();
        let soramimi = [("album", "Soramimi"), ("album_artist", "Nanatsukaze")];
        let tracks = ["JPB602601771", "JPB602601772", "JPB602601773"]
            .map(|isrc| local(1, &[&soramimi[..], &[("isrc", isrc)]].concat()));
        // One of the three, on a compilation.
        let best = found("Best", 100, 20, "2027-01-01");
        let recordings = json!([{"isrcs": ["JPB602601771"], "releases": [best]}]);
        let query = "isrc:(JPB602601771 OR JPB602601772 OR JPB602601773)";
        save(&cache, "recording", query, recordings);
        // Found by title with a fourth track, which isn't here.
        let ep = json!([found("Soramimi", 100, 4, "2026-02-01")]);
        save(&cache, "release", &by_title("Soramimi", "Nanatsukaze"), ep);
        assert_eq!(
            search(&cache, &tracks, None, &Splitter::default()).unwrap(),
            (Method::Tags, vec!["100 Soramimi".into()])
        );
    }

    #[test]
    fn an_artist_credited_by_another_name_is_looked_up() {
        const OTHER: &str = "a2b6c01e-6b23-4a55-ba3f-52851b1d2664";
        let cache = LookupCache::in_memory();
        let search = |artist| {
            let tracks = [local(1, &[("album", "Clover"), ("album_artist", artist)])];
            search(&cache, &tracks, None, &Splitter::default()).unwrap()
        };
        // The release credits 汐れいら, so searching by "Ushio Reira" finds
        // nothing good.
        let poor = json!([found("Clover Field", 40, 1, "")]);
        save(
            &cache,
            "release",
            &by_title("Clover", "Ushio Reira"),
            poor.clone(),
        );
        let artists = json!([
            {"id": REIRA, "name": "汐れいら", "sort-name": "Ushio Reira", "aliases": [{"name": "Reira Ushio"}]},
            {"id": OTHER, "name": "汐れいら", "sort-name": "Ushio, Reira"},
            {"id": "0b1c1b0e-7a1e-4c2f-9c2e-6b7f5e0c1d2a", "name": "Ushio Reira Band", "sort-name": "Ushio Reira Band"},
            {"id": "e807d2cf-0b93-4ba1-ba89-f62347719dfd", "name": "REIRA", "sort-name": "REIRA"},
        ]);
        save(&cache, "artist", &by_name("Ushio Reira"), artists);
        let clover = json!([found("Clover", 100, 1, "2026-09-02")]);
        let both = by_ids(r#""Clover""#, &[REIRA, OTHER]);
        save(&cache, "release", &both, clover.clone());
        let expected = vec!["100 Clover".into()];
        assert_eq!(search("Ushio Reira"), (Method::Tags, expected));

        // Tagged with the artist's own name: the first search matched them by
        // it (`artistname`) whatever the release credits, so a search by
        // their id would find nothing more and isn't made.
        save(&cache, "release", &by_title("Clover", "汐れいら"), poor);
        let reira = json!([{"id": REIRA, "name": "汐れいら", "sort-name": "Ushio Reira"}]);
        save(&cache, "artist", &by_name("汐れいら"), reira);
        save(&cache, "release", &by_ids(r#""Clover""#, &[REIRA]), clover);
        assert_eq!(search("汐れいら"), (Method::Tags, vec![]));
    }

    // Bugs caught: 0, False positives: 1
    #[test]
    fn split_artist_and_relaxed_title_search_finds_character_song_singles() {
        const HISAKO: &str = "542b9bd8-fd5b-4d40-b9dc-f7b37650086a";
        const KANATA: [&str; 3] = [
            "11111111-1111-4111-8111-111111111111",
            "22222222-2222-4222-8222-222222222222",
            "33333333-3333-4333-8333-333333333333",
        ];
        let cache = LookupCache::in_memory();
        let search = |album, artist, n| {
            let tags = [("album", album), ("album_artist", artist)];
            let tracks: Vec<_> = (1..=n).map(|id| local(id, &tags)).collect();
            let split = Splitter::new("; ", &["(CV:".into()]);
            search(&cache, &tracks, None, &split).unwrap()
        };
        let album = "Sora no Woto Character Image Song Single - Negaigoto Kimi to";
        let phrase = r"Sora no Woto Character Image Song Single \- Negaigoto Kimi to";
        let words =
            r#"("Sora" "no" "Woto" "Character" "Image" "Song" "Single" "Negaigoto" "Kimi" "to")"#;
        let poor = json!([found("Other", 40, 1, "")]);
        let hisako = json!([{"id": HISAKO, "name": "金元寿子", "sort-name": "Kanemoto, Hisako"}]);

        // Nothing by the title and the whole credit.
        let credit = "Kanata; Kanemoto Hisako";
        save(&cache, "release", &by_title(phrase, credit), poor.clone());
        // Each part is looked up on its own: "Kanata" matches three artists,
        // and "Kanemoto Hisako" resolves 金元寿子 via sort name.
        let kanata = KANATA.map(|id| json!({"id": id, "name": "Kanata"}));
        save(&cache, "artist", &by_name("Kanata"), json!(kanata));
        save(
            &cache,
            "artist",
            &by_name("Kanemoto Hisako"),
            hisako.clone(),
        );
        // Their ids still miss because of the extra word "Single".
        let ids = [&KANATA[..], &[HISAKO]].concat();
        let quoted = format!("\"{phrase}\"");
        save(&cache, "release", &by_ids(&quoted, &ids), poor.clone());
        // Word by word, "Adoration" shares most, but it's another single. The
        // match isn't exact, so its score is capped at 99.
        let hit = json!([
            found(
                r#"Sora no Woto Character Image Song "Negaigoto Kimi to""#,
                100,
                3,
                "2010-03-24"
            ),
            found(
                r#"Sora no Woto Character Image Song "Adoration""#,
                80,
                3,
                "2010-03-24"
            ),
        ]);
        save(&cache, "release", &by_ids(words, &ids), hit.clone());
        let expected = r#"99 Sora no Woto Character Image Song "Negaigoto Kimi to""#;
        let expected = (Method::Tags, vec![expected.to_string()]);
        assert_eq!(search(album, credit, 3), expected);

        // An artist with MusicBrainz's own name for them still gets the search
        // by words (but no second one by the exact title).
        save(
            &cache,
            "release",
            &by_title(phrase, "金元寿子"),
            poor.clone(),
        );
        save(&cache, "artist", &by_name("金元寿子"), hisako);
        save(&cache, "release", &by_ids(words, &[HISAKO]), hit);
        assert_eq!(search(album, "金元寿子", 1), expected);

        // Another release of the artist sharing only some words isn't a match.
        save(
            &cache,
            "release",
            &by_title("Love Song", "金元寿子"),
            poor.clone(),
        );
        let letter = json!([found("Love Letter", 100, 1, "2020-01-01")]);
        save(
            &cache,
            "release",
            &by_ids(r#"("Love" "Song")"#, &[HISAKO]),
            letter,
        );
        assert_eq!(search("Love Song", "金元寿子", 1), (Method::Tags, vec![]));

        // "Various Artists" never gets the search by words.
        let various = "Various Artists";
        save(
            &cache,
            "release",
            &by_title("Summer Hits 2020", various),
            poor,
        );
        let artist = json!([{"id": mb::VARIOUS_ARTISTS, "name": various, "sort-name": various}]);
        save(&cache, "artist", &by_name(various), artist);
        let hits = json!([found("Summer Hits", 100, 1, "2020-01-01")]);
        let words = r#"("Summer" "Hits" "2020")"#;
        save(
            &cache,
            "release",
            &by_ids(words, &[mb::VARIOUS_ARTISTS]),
            hits,
        );
        assert_eq!(
            search("Summer Hits 2020", various, 1),
            (Method::Tags, vec![])
        );
    }

    #[test]
    fn pairs_by_isrc_before_numbers() {
        // Numbered the other way round from the release.
        let tracks = [
            local(1, &[("track_number", "1"), ("isrc", "se-abc-15-00001")]),
            local(2, &[("track_number", "2")]),
        ];
        let out = suggestions(&tracks, &release(), None, &Splitter::new(";", &[]));
        assert_eq!(out[0].via, Some(Via::Isrc));
        assert_eq!(out[0].position.as_deref(), Some("2"));
        assert_eq!(find(&out[0], "title").unwrap().value, "Don’t Look Back");
        // Its number is the ISRC'd track's, so it's left unpaired.
        assert_eq!(out[1].via, None);
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn an_unknown_title_isnt_suggested() {
        // MusicBrainz writes "[unknown]" where it doesn't know a title
        // (Evangelion Symphony 2-13, 2026-11-28): the file's own title stays.
        // "[untitled]" is a title, for a track released without one.
        let mut r = release();
        r.media[0].tracks[0].title = "[untitled]".into();
        r.media[0].tracks[1].title = "[Unknown]".into();
        let tracks = album(&["Untitled", "Arigato (Thank you)"], &[]);
        let out = suggestions(&tracks, &r, None, &Splitter::new(";", &[]));
        assert_eq!(find(&out[0], "title").unwrap().value, "[untitled]");
        assert_eq!(out[1].position.as_deref(), Some("2"));
        assert!(find(&out[1], "title").is_none(), "{:?}", out[1]);
        // Its other values are still suggested, the track's own too.
        assert_eq!(find(&out[1], "album").unwrap().value, "Thaw");
        assert_eq!(find(&out[1], "isrc").unwrap().value, "SEABC1500001");
        // Nor where the file has no title: autofill's from the file name stays.
        let tracks = [
            local(1, &[("track_number", "1")]),
            local(2, &[("track_number", "2")]),
        ];
        let out = suggestions(&tracks, &r, None, &Splitter::new(";", &[]));
        assert_eq!(out[1].position.as_deref(), Some("2"));
        assert!(find(&out[1], "title").is_none(), "{:?}", out[1]);
    }

    fn release() -> Release {
        serde_json::from_str(
            r#"{
            "id": "8bd5c2c7-af25-43d0-933c-1faf685204a6", "title": "Thaw", "date": "2015-03-29",
            "country": "XW", "barcode": "", "status": "Official",
            "artist-credit": [{"name": "4ikai", "joinphrase": "", "artist": {"id": "445bdfac-1d9f-44a9-afd4-2242a0cae45a", "sort-name": "Aikai"}}],
            "release-group": {"id": "b65ecc8f-ee13-4270-abbe-b47654d8ce73", "primary-type": "Single", "secondary-types": [],
                "first-release-date": "2015-03-29", "genres": []},
            "label-info": [{"catalog-number": null, "label": {"name": "[no label]"}}],
            "genres": [{"name": "ambient", "count": 2}, {"name": "drum and bass", "count": 3}],
            "text-representation": {"script": "Latn", "language": "eng"},
            "media": [{"position": 1, "format": "Digital Media", "track-count": 2, "tracks": [
                {"id": "t1", "position": 1, "title": "Thaw", "length": 237000,
                 "artist-credit": [{"name": "4ikai", "joinphrase": "", "artist": {"id": "445bdfac-1d9f-44a9-afd4-2242a0cae45a", "sort-name": "Aikai"}}],
                 "recording": {"id": "rec-1", "isrcs": []}},
                {"id": "t2", "position": 2, "title": "Don’t Look Back", "length": 200000,
                 "recording": {"id": "rec-2", "isrcs": ["SEABC1500001"]}}
            ]}]
        }"#,
        )
        .unwrap()
    }

    fn find<'a>(t: &'a TrackSuggestions, kind: &str) -> Option<&'a Suggestion> {
        t.suggestions.iter().find(|s| s.kind == kind)
    }

    #[test]
    fn comparisons_ignore_formatting() {
        assert!(!differs("title", "Don't Look Back", "Don’t Look Back"));
        assert!(!differs("title", "Wait...", "Wait…"));
        assert!(differs("title", "thaw", "Thaw"));
        assert!(!differs(
            "artist",
            "Nishikino Maki(CV. Pile)",
            "Nishikino Maki(CV.Pile)"
        ));
        assert!(!differs("track_number", "01", "1"));
        assert!(!differs("track_number", "3/12", "3"));
        assert!(!differs("date", "2015", "2015-03-29"));
        assert!(!differs("date", "05/2003", "2003-05-01"));
        assert!(differs("date", "2014", "2015-03-29"));
        assert!(differs("date", "soon", "2015"));
        assert_eq!(genre_case("drum and bass"), "Drum and Bass");
        assert_eq!(genre_case("j-pop"), "J-Pop");
        assert_eq!(
            format_summary(["CD", "CD", "DVD"].into_iter().map(Some)).as_deref(),
            Some("2×CD + DVD")
        );
    }

    #[test]
    fn several_values_are_joined_by_the_separator() {
        let mut r = release();
        r.artist_credit = serde_json::from_str(
            r#"[{"name": "4ikai", "joinphrase": " & ", "artist": {"id": "a-1", "sort-name": "Aikai"}},
                {"name": "Friend", "joinphrase": "", "artist": {"id": "a-2", "sort-name": "Friend"}}]"#,
        )
        .unwrap();
        let group = r.release_group.as_mut().unwrap();
        group.secondary_types = vec!["Soundtrack".into(), "Live".into()];
        let values = release_values(&r, " / ");
        let get = |k: &str| {
            values
                .iter()
                .find(|(kind, _)| *kind == k)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(get("album_artist"), Some("4ikai & Friend"));
        assert_eq!(get("album_artists"), Some("4ikai / Friend"));
        assert_eq!(get("mb_release_artist_id"), Some("a-1 / a-2"));
        assert_eq!(get("release_type"), Some("single / soundtrack / live"));
        // The most voted first.
        assert_eq!(get("genre"), Some("Drum and Bass / Ambient"));

        // The second track has no credit of its own: the release's applies.
        let medium = &r.media[0];
        let values = track_values(&r, medium, &medium.tracks[1], None, ";");
        let get = |k: &str| {
            values
                .iter()
                .find(|(kind, _)| *kind == k)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(get("artist"), Some("4ikai & Friend"));
        assert_eq!(get("artists"), Some("4ikai;Friend"));
        assert_eq!(get("mb_artist_id"), Some("a-1;a-2"));
        assert_eq!(
            joined(["a".into(), " ".into(), "a".into(), "b".into()], ";").as_deref(),
            Some("a;b")
        );
        assert_eq!(joined([], ";"), None);
    }

    #[test]
    fn names_are_split_at_the_phrases_on_both_sides() {
        let mut r = release();
        r.artist_credit = serde_json::from_str(
            r#"[{"name": "4ikai", "joinphrase": " feat. ", "artist": {"id": "a-1", "sort-name": "Aikai"}},
                {"name": "Rin (CV. Riho)", "joinphrase": "", "artist": {"id": "a-2", "sort-name": "Riho"}}]"#,
        )
        .unwrap();
        let split = Splitter::new(";", &["feat.".into(), "ft.".into(), "(CV".into()]);
        // Track 2 has no credit of its own: the release's applies.
        let with = |artist: &str| {
            let shared = [("artist", artist), ("album_artist", "4ikai")];
            let tracks = album(&["Thaw", "Don’t Look Back"], &shared);
            suggestions(&tracks, &r, None, &split).remove(1)
        };
        let t = &with("4ikai ft. Rin (CV: Riho)");
        // Split alike, the credits agree, whatever joined them.
        assert!(find(t, "artist").is_none());
        let album_artist = find(t, "album_artist").unwrap();
        assert_eq!(album_artist.current.as_deref(), Some("4ikai"));
        assert_eq!(album_artist.value, "4ikai;Rin;Riho");
        assert_eq!(find(t, "artists").unwrap().value, "4ikai;Rin;Riho");
        // Sort names sort the whole credit.
        assert_eq!(find(t, "artist_sort").unwrap().value, "Aikai feat. Riho");

        let t = with("4ikai");
        let artist = find(&t, "artist").unwrap();
        assert_eq!(artist.current.as_deref(), Some("4ikai"));
        assert_eq!(artist.value, "4ikai;Rin;Riho");
        // The tag as the album has it now, split as the import would.
        let t = with("Rin (CV. Riho)");
        let artist = find(&t, "artist").unwrap();
        assert_eq!(artist.current.as_deref(), Some("Rin;Riho"));
    }

    #[test]
    fn substitutions_run_on_both_sides_once_names_are_split() {
        use crate::substitute::{Substitute, Substitution};
        let sub = |expression: &str, tag: &str| {
            Substitute::new(&Substitution {
                expression: expression.into(),
                tags: vec![tag.into()],
            })
            .unwrap()
        };
        let split = Splitter::new(";", &[]).substituting(vec![
            sub("s/^drum and bass$/DnB/i", "genre"),
            sub(r"s/ \(Live\)$//", "title"),
            sub("s/^/Year /", "date"),
        ]);
        let tracks = album(&["Thaw (Live)", "Don’t Look Back"], &[]);
        let out = suggestions(&tracks, &release(), None, &split);
        // MusicBrainz's genres, each on its own.
        assert_eq!(find(&out[0], "genre").unwrap().value, "DnB;Ambient");
        // The title as the import would write it: nothing to suggest.
        assert!(find(&out[0], "title").is_none());
        // Nor a value the import would refuse.
        assert!(find(&out[0], "date").is_none());
    }

    #[test]
    fn fills_empty_tags_and_suggests_changes() {
        let tags = [
            ("title", "Thaw (Original Mix)"),
            ("artist", "4ikai"),
            ("album", "Thaw"),
            ("date", "2015"),
            ("genre", "Electronic"),
            ("track_number", "1"),
        ];
        let first = heard(local(10, &tags), &[("rec-1", 0.98)]);
        let second = local(11, &[("title", "Don't look back"), ("track_number", "2")]);
        let out = suggestions(&[first, second], &release(), None, &Splitter::new(";", &[]));

        let t = &out[0];
        assert_eq!(t.via, Some(Via::Acoustid));
        assert_eq!(t.position.as_deref(), Some("1"));
        let title = find(t, "title").unwrap();
        assert_eq!(title.current.as_deref(), Some("Thaw (Original Mix)"));
        assert_eq!(title.value, "Thaw");
        // Already right, or right enough: not suggested.
        assert!(find(t, "artist").is_none());
        assert!(find(t, "album").is_none());
        assert!(find(t, "date").is_none());
        // Genre is the user's call once set.
        assert!(find(t, "genre").is_none());
        // Empty tags get MusicBrainz's values.
        assert_eq!(find(t, "album_artist").unwrap().value, "4ikai");
        assert_eq!(find(t, "album_artist").unwrap().current, None);
        assert_eq!(find(t, "track_total").unwrap().value, "2");
        assert_eq!(find(t, "mb_recording_id").unwrap().value, "rec-1");
        assert_eq!(find(t, "acoustid").unwrap().value, "acoustid-rec-1");
        assert_eq!(find(t, "release_type").unwrap().value, "single");
        assert_eq!(find(t, "artist_sort").unwrap().value, "Aikai");
        // "[no label]" and an empty barcode aren't values.
        assert!(find(t, "label").is_none());
        assert!(find(t, "barcode").is_none());

        // Paired by its track number; the title differs only in case.
        let t = &out[1];
        assert_eq!(t.via, Some(Via::Position));
        assert_eq!(find(t, "title").unwrap().value, "Don’t Look Back");
        assert_eq!(find(t, "genre").unwrap().value, "Drum and Bass;Ambient");
        // No track credit: the release's.
        assert_eq!(find(t, "artist").unwrap().value, "4ikai");
        assert_eq!(find(t, "isrc").unwrap().value, "SEABC1500001");
        assert!(find(t, "acoustid").is_none());
    }

    #[test]
    fn romanized_suggestions_say_what_they_replace() {
        let mut original = release();
        original.title = "雪解け".into();
        original.media[0].tracks[0].title = "雪解け".into();
        original.media[0].tracks[1].title = "振り返らない".into();
        // The first title has no romanization: it stays in Japanese.
        let mut romanized = release();
        romanized.media[0].tracks[0].title = "雪解け".into();

        let mut tracks = album(&["Thaw", "Don't Look Back"], &[("album", "Thaw")]);
        tracks[0].values.insert("album".into(), "雪解け ".into());
        tracks[0] = heard(tracks[0].clone(), &[("rec-1", 1.0)]);
        let split = Splitter::new(";", &[]);
        let out = suggestions(&tracks, &romanized, Some(&original), &split);

        // The tag is the original-script value: a pure romanization.
        let album = find(&out[0], "album").unwrap();
        assert_eq!(album.value, "Thaw");
        assert_eq!(album.original.as_deref(), Some("雪解け"));
        assert!(album.romanizes);
        // A tag that sorts A–Z is never traded for one that doesn't.
        assert_eq!(out[0].via, Some(Via::Acoustid));
        assert!(find(&out[0], "title").is_none());
        // Already romanized, typographic apostrophe aside.
        assert!(find(&out[1], "album").is_none());
        assert!(find(&out[1], "title").is_none());
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn romanized_names_are_split_on_every_side() {
        let credited = |name: &str, second: &str| -> Release {
            let credit = json!([{"name": name, "artist": {"id": "a-1", "sort-name": "Riho"}}]);
            let mut r = release();
            r.artist_credit = serde_json::from_value(credit).unwrap();
            r.media[0].tracks[0].artist_credit.clear();
            let guest = json!([{"name": second, "artist": {"id": "a-2", "sort-name": "Giga"}}]);
            r.media[0].tracks[1].artist_credit = serde_json::from_value(guest).unwrap();
            r
        };
        let original = credited("凛 (CV. 里穂)", "ギガ");
        let mut tracks = album(&["Thaw", "Don’t Look Back"], &[]);
        let rin = "凛（CV：里穂）";
        for (track, own) in tracks.iter_mut().zip([[rin, rin], ["Reol", "   "]]) {
            for (kind, name) in ["artist", "album_artist"].into_iter().zip(own) {
                track.values.insert(kind.into(), name.into());
            }
        }
        let split = Splitter::new(";", &["(CV".into()]);
        let romanized = credited("Rin (CV. Riho)", "Giga");
        let out = suggestions(&tracks, &romanized, Some(&original), &split);
        for kind in ["artist", "album_artist"] {
            let artist = find(&out[0], kind).unwrap();
            assert_eq!(artist.value, "Rin;Riho");
            assert_eq!(artist.current.as_deref(), Some("凛;里穂"));
            assert_eq!(artist.original.as_deref(), Some("凛;里穂"));
            assert!(artist.romanizes);
        }
        // Romanized, it's still the same artist, so the sort name is right on
        // its own; "Reol" is another one.
        let sort = |t: usize, kind| {
            let s = find(&out[t], kind).unwrap();
            (s.value.as_str(), s.follows_artist)
        };
        assert_eq!(sort(0, "artist_sort"), ("Riho", false));
        assert_eq!(sort(0, "album_artist_sort"), ("Riho", false));
        let guest = find(&out[1], "artist").unwrap();
        assert_eq!(guest.original.as_deref(), Some("ギガ"));
        assert!(!guest.romanizes);
        assert_eq!(sort(1, "artist_sort"), ("Giga", true));
        let own = find(&out[1], "album_artist").unwrap();
        assert_eq!(own.original.as_deref(), Some("凛;里穂"));
        // Its album artist is blank, so there is none to follow.
        assert_eq!(sort(1, "album_artist_sort"), ("Riho", false));
    }

    #[test]
    fn sort_names_follow_their_artist() {
        let others = [
            ("artist", "Someone Else"),
            ("album_artist", "Another Artist"),
        ];
        let tracks = [
            heard(local(1, &others), &[("rec-1", 1.0)]),
            local(2, &[("track_number", "2")]),
        ];
        let split = Splitter::new(";", &[]);
        let out = suggestions(&tracks, &release(), None, &split);
        // The artist and album_artist differ: sort names are still offered so
        // accepting the artist writes them too, but marked `follows_artist` so
        // they aren't auto-ticked on their own. With none, they fill in alone.
        for (t, follows) in [(&out[0], true), (&out[1], false)] {
            for (kind, sort) in [
                ("artist", "artist_sort"),
                ("album_artist", "album_artist_sort"),
            ] {
                assert!(find(t, kind).is_some());
                let sort = find(t, sort).unwrap();
                assert_eq!(
                    (sort.value.as_str(), sort.follows_artist),
                    ("Aikai", follows)
                );
            }
        }

        // When a differing parent artist isn't suggested at all (local Latin
        // kept over non-Latin MusicBrainz credit), its sort name is dropped.
        let mut jp = release();
        let credit = json!([{"name": "ぎが", "artist": {"id": "g", "sort-name": "Giga"}}]);
        jp.media[0].tracks[0].artist_credit = serde_json::from_value(credit).unwrap();
        let latin = local(1, &[("artist", "Reol"), ("track_number", "1")]);
        let kept = suggestions(&[latin], &jp, Some(&jp), &split);
        assert!(find(&kept[0], "artist").is_none());
        assert!(find(&kept[0], "artist_sort").is_none());
    }

    #[test]
    fn numbers_only_pair_on_a_release_shaped_like_the_album() {
        let tracks = album(&["Intro", "Outro", "Bonus"], &[]);
        let out = suggestions(&tracks, &release(), None, &Splitter::new(";", &[]));
        assert!(out.iter().all(|t| t.via.is_none()));
        assert!(find(&out[0], "title").is_none());
    }

    #[test]
    fn pairs_by_title_and_leaves_strays_with_album_values() {
        let tracks = [
            local(1, &[("title", "don't look back!")]),
            local(2, &[("title", "Bonus")]),
        ];
        let out = suggestions(&tracks, &release(), None, &Splitter::new(";", &[]));
        assert_eq!(out[0].via, Some(Via::Title));
        assert_eq!(out[0].position.as_deref(), Some("2"));
        assert_eq!(out[1].via, None);
        assert!(find(&out[1], "title").is_none());
        assert_eq!(find(&out[1], "album").unwrap().value, "Thaw");
    }

    /// AcoustID's answer for one fingerprint: these recordings.
    fn hit(score: f64, recordings: serde_json::Value) -> Vec<AcoustResult> {
        let found = json!([{"id": "a", "score": score, "recordings": recordings}]);
        serde_json::from_value(found).unwrap()
    }

    /// A recording by `artist`, on releases with this id and track count.
    fn rec(artist: &str, releases: &[(&str, u32)]) -> serde_json::Value {
        let release = |(id, n): &(&str, u32)| json!({"id": id, "title": id, "track_count": n});
        let releases: Vec<_> = releases.iter().map(release).collect();
        let id = format!("{artist} on {releases:?}");
        json!({"id": id, "artists": [{"name": artist}], "releases": releases})
    }

    #[test]
    fn acoustid_picks_the_release_most_tracks_are_on() {
        let first = json!([{"id": "rec-1", "releases": [
            {"id": "single", "title": "Thaw", "track_count": 2, "mediums": [{"position": 1, "format": "Digital Media", "tracks": [{"position": 1}]}]},
            {"id": "best-of", "title": "Best Of", "track_count": 20, "mediums": [{"position": 1, "format": "CD", "tracks": [{"position": 7}]}]}
        ]}]);
        let second = json!([{"id": "rec-2", "releases": [
            {"id": "single", "title": "Thaw", "track_count": 2, "mediums": []}
        ]}]);
        let results = [hit(0.97, first), hit(0.9, second)];
        let tracks = [local(1, &[("album", "Thaw")]), local(2, &[])];
        let split = Splitter::default();
        let (candidates, trusted) = audio_candidates(&tracks, &results, &split);
        assert!(trusted);
        assert_eq!(candidates[0].id, "single");
        assert_eq!(candidates[0].matched, 2);
        assert_eq!(candidates[1].id, "best-of");
        assert_eq!(candidates[1].format.as_deref(), Some("CD"));

        let (none, trusted) = audio_candidates(&tracks, &[vec![], vec![]], &split);
        assert!(none.is_empty() && !trusted);
    }

    #[test]
    fn equal_releases_rank_the_same_every_time() {
        // Two releases every track is on: their sums of scores must come out
        // exactly equal, so the stable order picks, not rounding.
        let n = 60;
        let releases = ["b", "a"].map(|id| json!({"id": id, "title": "Album", "track_count": n}));
        let results: Vec<Vec<AcoustResult>> = (0..n)
            .map(|i| {
                let score = 0.5 + f64::from(i * 37 % 50) / 101.0;
                hit(score, json!([{"id": i.to_string(), "releases": releases}]))
            })
            .collect();
        let tracks: Vec<Local> = (0..n).map(|i| local(i.into(), &[])).collect();
        for _ in 0..20 {
            let (candidates, _) = audio_candidates(&tracks, &results, &Splitter::default());
            assert_eq!(candidates[0].id, "a");
        }
    }

    #[test]
    fn equal_releases_prefer_a_dated_one() {
        let recordings = json!([{"id": "rec-1", "releases": [
            {"id": "pseudo", "title": "Nichijou Character song", "track_count": 1},
            {"id": "cd", "title": "日常のキャラクターソング", "track_count": 1, "date": {"year": 2011, "month": 10, "day": 26}}
        ]}]);
        let results = [hit(1.0, recordings)];
        let (candidates, _) = audio_candidates(&[local(1, &[])], &results, &Splitter::default());
        assert_eq!(candidates[0].id, "cd");
        assert_eq!(candidates[0].date.as_deref(), Some("2011-10-26"));
        assert_eq!(
            title_key("Made in Abyss: Original Soundtrack!"),
            title_key("MADE IN ABYSS ORIGINAL SOUNDTRACK")
        );
    }

    #[test]
    fn acoustid_prefers_the_albums_own_artist_over_a_merged_cover() {
        // One track bought from a 5-track EP. AcoustID's track for it also
        // holds another artist's cover, out as a 1-track single: its exact
        // track count mustn't win over the album's own release.
        let results = [hit(
            0.998,
            json!([
                {"id": "rec-own", "artists": [{"name": "鈴木雅之", "joinphrase": " feat. "}, {"name": "伊原六花"}], "releases": [
                    {"id": "ep", "title": "ラブ・ドラマティック", "track_count": 5, "date": {"year": 2019}}]},
                {"id": "rec-cover", "artists": [{"name": "AmaLee"}], "releases": [
                    {"id": "cover", "title": "Love Dramatic", "track_count": 1, "date": {"year": 2020}}]}
            ]),
        )];
        let split = Splitter::new(";", &["feat.".into()]);
        let tags = [
            ("date", "2019"),
            ("artist", "鈴木 雅之 feat. 伊原六花"),
            ("album_artist", "鈴木 雅之"),
        ];
        let (candidates, trusted) = audio_candidates(&[local(1, &tags)], &results, &split);
        assert!(trusted);
        let ranked = candidates.iter().map(|c| (&*c.id, c.artist.as_deref()));
        let own = ("ep", Some("鈴木雅之 feat. 伊原六花"));
        assert_eq!(ranked.collect::<Vec<_>>(), [own, ("cover", Some("AmaLee"))]);
        // With no artist to go by, the exact track count still decides.
        let (candidates, _) = audio_candidates(&[local(1, &tags[..1])], &results, &split);
        assert_eq!(candidates[0].id, "cover");
    }

    #[test]
    fn names_compare_loosely_and_either_way_round() {
        let names = |n: &[&str]| n.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let same = |own: &[&str], credited: &[&str]| credited_to(&names(own), &names(credited));
        assert!(same(&["鈴木 雅之"], &["鈴木雅之"]));
        assert!(same(&["Suzuki Masayuki"], &["Masayuki Suzuki"]));
        assert!(same(&["Ushio Reira"], &["Ushio, Reira"]));
        assert!(same(&["!!!"], &["!!!"]));
        assert!(!same(&["!!!"], &["???"]));
        assert!(!same(&["鈴木 雅之"], &["AmaLee"]));
        assert!(!same(&[""], &[""]));
    }

    #[test]
    fn a_partly_recognized_album_still_goes_by_its_artist() {
        // Two tracks of a 5-track EP, one recognized: its recording is also
        // on a 2-track cover single, whose count matches the album's.
        let first = hit(
            0.998,
            json!([rec("4ikai", &[("ep", 5)]), rec("Someone", &[("cover", 2)])]),
        );
        let tracks = [1, 2].map(|n| local(n, &[("artist", "4ikai")]));
        // The other track unknown, or known by AcoustID but with no recording.
        let unlinked = json!([{"id": "a2", "score": 0.99}]);
        for other in [Vec::new(), serde_json::from_value(unlinked).unwrap()] {
            let results = [first.clone(), other];
            let (candidates, _) = audio_candidates(&tracks, &results, &Splitter::default());
            assert_eq!(candidates[0].id, "ep");
        }
    }

    #[test]
    fn releases_alike_but_for_which_track_agrees_tie() {
        let release: mb::AcoustRelease =
            serde_json::from_str(r#"{"id": "r", "track_count": 2}"#).unwrap();
        let tally = |scores: [f64; 2]| Tally {
            release: &release,
            scores: scores.into_iter().enumerate().collect(),
            credit: None,
            slots: HashSet::from([ReleaseSlot::Position(1, 1), ReleaseSlot::Position(1, 2)]),
        };
        let tracks = [local(1, &[]), local(2, &[])];
        assert_eq!(
            tally([1.9, 0.95]).rank(&tracks, 2),
            tally([0.9, 1.95]).rank(&tracks, 2)
        );
    }

    #[test]
    fn an_artist_bonus_stays_with_the_recording_that_earned_it() {
        // On "mixed", the track's best match is someone else's recording;
        // its own artist's there matches less well than on "own".
        let results = [
            hit(0.99, json!([rec("Someone", &[("mixed", 1)])])),
            hit(0.55, json!([rec("4ikai", &[("mixed", 1)])])),
            hit(0.9, json!([rec("4ikai", &[("own", 1)])])),
        ]
        .concat();
        let tracks = [local(1, &[("artist", "4ikai")])];
        let (candidates, _) = audio_candidates(&tracks, &[results], &Splitter::default());
        assert_eq!(candidates[0].id, "own");
    }

    #[test]
    fn one_agreeing_track_doesnt_outweigh_a_release_with_all_of_them() {
        // Twelve tracks, three recognized: "all" holds the three under
        // another spelling of the artist; "one" holds one, as tagged.
        let all = |n: u32| {
            let mut all = rec("4ikai feat. Someone", &[("all", 12)]);
            all["id"] = json!(n.to_string());
            all
        };
        let mut results = vec![
            hit(1.0, json!([all(1), rec("4ikai", &[("one", 12)])])),
            hit(1.0, json!([all(2)])),
            hit(1.0, json!([all(3)])),
        ];
        results.resize(12, Vec::new());
        let tracks: Vec<Local> = (1..=12).map(|n| local(n, &[("artist", "4ikai")])).collect();
        let (candidates, trusted) = audio_candidates(&tracks, &results, &Splitter::new(";", &[]));
        assert_eq!(candidates[0].id, "all");
        assert!(trusted);
    }

    #[test]
    fn a_credit_is_compared_whole_and_split_too() {
        let first = |artist: &str, credit: serde_json::Value, split: &Splitter| {
            let mut own = rec("", &[("album", 3)]);
            own["artists"] = credit;
            let results = [hit(0.99, json!([own, rec("Someone", &[("cover", 1)])]))];
            let tracks = [local(1, &[("artist", artist)])];
            audio_candidates(&tracks, &results, split).0.remove(0).id
        };
        // A joint credit the rules don't split, as printed.
        let plain = Splitter::new(";", &[]);
        let joint = json!([{"name": "4ikai", "joinphrase": " & "}, {"name": "Friend"}]);
        assert_eq!(first("4ikai & Friend", joint, &plain), "album");
        // A group's with its members, which the brackets keep whole.
        let group = json!([{"name": "Unit", "joinphrase": "（"}, {"name": "Aki", "joinphrase": "、"},
            {"name": "Mio", "joinphrase": "、"}, {"name": "Rin", "joinphrase": "）"}]);
        assert_eq!(first("Unit (Aki; Mio; Rin)", group, &plain), "album");
        // But two names the rules part aren't one run together.
        let run_together = json!([{"name": "BLACKPINK"}]);
        assert_eq!(first("Black;Pink", run_together, &plain), "cover");
        // One name of a credit the rules split: the featured singer alone.
        let feat = Splitter::new(";", &["feat.".into(), "(CV".into()]);
        let featured = json!([{"name": "鈴木雅之", "joinphrase": " feat. "}, {"name": "伊原六花"}]);
        assert_eq!(first("伊原六花", featured, &feat), "album");
        let voiced = json!([{"name": "Rin (CV. Riho)"}]);
        assert_eq!(first("Riho", voiced, &feat), "album");
        // Each name of a joint credit split, too.
        let both = json!([{"name": "4ikai", "joinphrase": " & "}, {"name": "Rin (CV. Riho)"}]);
        assert_eq!(first("Rin", both, &feat), "album");
        // And the release a compilation is listed as is by its own artists.
        let mut compilation = rec("4ikai", &[("best", 20)]);
        compilation["releases"][0]["artists"] = json!([{"name": "Various Artists"}]);
        let results = [hit(0.99, json!([compilation]))];
        let (c, _) = audio_candidates(&[local(1, &[])], &results, &plain);
        assert_eq!(c[0].artist.as_deref(), Some("Various Artists"));
    }

    #[test]
    fn listed_releases_take_the_romanized_titles_and_names_they_share() {
        let mut original = release();
        original.title = "ラブ・ドラマティック".into();
        original.artist_credit = serde_json::from_str(
            r#"[{"name": "鈴木雅之", "joinphrase": " feat. ", "artist": {"id": "s"}},
                {"name": "伊原六花", "artist": {"id": "i"}}]"#,
        )
        .unwrap();
        original.media[0].tracks[1].title = "ラブ・ドラマティック (Instrumental)".into();
        let mut romanized = original.clone();
        romanized.title = "Love Dramatic".into();
        romanized.artist_credit[0].name = "Suzuki Masayuki".into();
        romanized.artist_credit[1].name = "Ihara Rikka".into();
        romanized.media[0].tracks[1].title = "Love Dramatic (Instrumental)".into();
        // Two tracks titled alike: the first reading counts.
        for (r, readings) in [
            (&mut original, ["明日", "明日"]),
            (&mut romanized, ["Ashita", "Asu"]),
        ] {
            for reading in readings {
                let mut track = r.media[0].tracks[0].clone();
                track.title = reading.into();
                r.media[0].tracks.push(track);
            }
        }
        let (titles, credits) = readings(&original, &romanized);
        let title = |t: &str| titles.get(&title_key(t)).map(String::as_str);
        let artist = |a: &str| credits.get(&title_key(a)).map(String::as_str);

        assert_eq!(title("ラブ・ドラマティック"), Some("Love Dramatic"));
        let instrumental = title("ラブ・ドラマティック (Instrumental)");
        assert_eq!(instrumental, Some("Love Dramatic (Instrumental)"));
        assert_eq!(title("明日"), Some("Ashita"));
        assert_eq!(title("Funky Flag"), None);
        assert_eq!(title("かぐや様"), None);
        // AcoustID prints some credits without their spaces.
        let both = Some("Suzuki Masayuki feat. Ihara Rikka");
        assert_eq!(artist("鈴木雅之 feat. 伊原六花"), both);
        assert_eq!(artist("鈴木雅之feat.伊原六花"), both);
        // One of its artists alone, but not within another name or credit.
        assert_eq!(artist("鈴木 雅之"), Some("Suzuki Masayuki"));
        assert_eq!(artist("鈴木雅之とその仲間"), None);
        assert_eq!(artist("鈴木雅之 & 藤澤慶昌"), None);
    }

    #[test]
    fn a_release_by_someone_else_is_flagged() {
        // The artist flagged for a track with these tags, on a release shown
        // as it is or romanized.
        let shown_as = |release: &Release, shown: &Release, values: &[(&str, &str)]| {
            let tracks = [heard(local(1, values), &[("rec-1", 1.0)])];
            let mapped = map_tracks(&tracks, release, None);
            let split = Splitter::new(";", &[]);
            other_artist(&tracks, release, shown, &mapped, &split)
        };
        let flag = |r: &Release, values: &[(&str, &str)]| shown_as(r, r, values);
        // `release()` with this credit, of the first track too.
        let by = |credit: serde_json::Value| {
            let mut r = release();
            r.artist_credit = serde_json::from_value(credit).unwrap();
            r.media[0].tracks[0].artist_credit = r.artist_credit.clone();
            r
        };
        // As credited, or by its sort name: the album's own.
        assert_eq!(flag(&release(), &[("artist", "4ikai")]), None);
        assert_eq!(flag(&release(), &[("artist", "Aikai")]), None);
        // Someone else's, then; and with no artist tag, nothing to go by.
        let flagged = flag(&release(), &[("artist", "AmaLee")]);
        assert_eq!(flagged.as_deref(), Some("4ikai"));
        assert_eq!(flag(&release(), &[]), None);

        // A joint credit as the romanized release prints it is its own, too.
        let by_two = |one: &str, other: &str| {
            by(
                json!([{"name": one, "joinphrase": " & ", "artist": {"id": "1"}},
                {"name": other, "artist": {"id": "2"}}]),
            )
        };
        let (original, romanized) = (by_two("花譜", "理芽"), by_two("KAF", "RIM"));
        let own = [("artist", "KAF & RIM")];
        assert_eq!(shown_as(&original, &romanized, &own), None);
        assert_eq!(flag(&original, &own).as_deref(), Some("花譜 & 理芽"));

        // A compilation: "Various Artists" on both sides says nothing; the
        // track's credit (an alias of its artist, here) decides.
        let mut various = by(json!([{"name": "汐れいら", "artist": {"id": "c9c4b066",
            "sort-name": "Ushio, Reira", "aliases": [{"name": "Reira Ushio"}]}}]));
        various.artist_credit =
            by(json!([{"name": "Various Artists", "artist": {"id": mb::VARIOUS_ARTISTS}}]))
                .artist_credit;
        let va = ("album_artist", "Various Artists");
        assert_eq!(flag(&various, &[va, ("artist", "Reira Ushio")]), None);
        let flagged = flag(&various, &[va, ("artist", "AmaLee")]);
        assert_eq!(flagged.as_deref(), Some("汐れいら"));
        assert_eq!(flag(&various, &[va]), None);
        // A sort name is one name, whatever parts names: "Bush, Kate" isn't
        // the band "Bush".
        let kate =
            by(json!([{"name": "Kate Bush", "artist": {"id": "k", "sort-name": "Bush, Kate"}}]));
        let by = |artist: &str| {
            let tracks = [heard(local(1, &[("artist", artist)]), &[("rec-1", 1.0)])];
            let mapped = map_tracks(&tracks, &kate, None);
            other_artist(&tracks, &kate, &kate, &mapped, &Splitter::new(",", &[]))
        };
        assert_eq!(by("Bush").as_deref(), Some("Kate Bush"));
        assert_eq!(by("Kate Bush"), None);
    }

    /// What `tracks` lack of the release, paired as identify pairs them: a
    /// track as "2 Title", a disc as "Disc 2, DVD-Video, 5 tracks".
    fn lacking(tracks: &[Local], release: &Release, original: Option<&Release>) -> Vec<String> {
        listed(&missing(release, &map_tracks(tracks, release, original)))
    }

    fn listed(missing: &[Missing]) -> Vec<String> {
        missing
            .iter()
            .map(|m| match m {
                Missing::Track {
                    position, title, ..
                } => format!("{position} {title}"),
                Missing::Disc {
                    disc,
                    format,
                    tracks,
                    ..
                } => format!(
                    "Disc {disc}, {}, {tracks} tracks",
                    format.as_deref().unwrap_or("?")
                ),
            })
            .collect()
    }

    #[test]
    fn the_releases_tracks_the_album_lacks_are_listed() {
        let tracks = album(&["Thaw"], &[]);
        assert_eq!(lacking(&tracks, &release(), None), ["2 Don’t Look Back"]);
        // Every track there: nothing.
        let tracks = album(&["Thaw", "Don't Look Back"], &[]);
        assert!(lacking(&tracks, &release(), None).is_empty());
    }

    #[test]
    fn nothing_paired_says_nothing_about_what_the_album_lacks() {
        let tracks = [local(1, &[("title", "Something else")])];
        assert!(lacking(&tracks, &release(), None).is_empty());
    }

    #[test]
    fn a_disc_with_none_paired_is_listed_whole() {
        let mut r = release();
        let mut dvd = r.media[0].clone();
        dvd.position = Some(2);
        dvd.format = Some("DVD-Video".into());
        for (i, t) in dvd.tracks.iter_mut().enumerate() {
            t.title = format!("Music video {}", i + 1);
            t.recording = None;
        }
        let mut third = r.media[0].clone();
        third.position = Some(3);
        third.tracks.truncate(1);
        third.tracks[0].title = "Bonus".into();
        third.tracks[0].recording = None;
        r.media.push(dvd);
        r.media.push(third);
        // Disc 1's track 1, and disc 3's.
        let tracks = [
            album(&["Thaw"], &[("disc_number", "1")]),
            album(&["Bonus"], &[("disc_number", "3")]),
        ]
        .concat();
        assert_eq!(
            lacking(&tracks, &r, None),
            ["1-2 Don’t Look Back", "Disc 2, DVD-Video, 2 tracks"]
        );
    }

    #[test]
    fn a_romanized_release_lists_the_titles_as_shown() {
        let original = release();
        let mut romanized = release();
        romanized.media[0].tracks[1].title = "Romanized".into();
        // Paired by the original's title.
        let tracks = [local(1, &[("title", "Don’t Look Back")])];
        assert_eq!(lacking(&tracks, &romanized, Some(&original)), ["1 Thaw"]);
        let tracks = [local(1, &[("title", "Thaw")])];
        assert_eq!(
            lacking(&tracks, &romanized, Some(&original)),
            ["2 Romanized"]
        );
    }

    /// `release()` with a second disc copying the first, titled the same.
    fn two_discs_same_titles() -> Release {
        let mut r = release();
        let mut second = r.media[0].clone();
        second.position = Some(2);
        for t in &mut second.tracks {
            t.id = format!("{}-2", t.id);
            t.recording = None;
        }
        r.media.push(second);
        r
    }

    #[test]
    fn a_title_on_two_discs_pairs_at_the_tracks_own_disc() {
        let r = two_discs_same_titles();
        let tracks = album(&["Thaw"], &[("disc_number", "2")]);
        let mapped = map_tracks(&tracks, &r, None);
        assert_eq!(mapped[0], Some((1, 0, Via::Title)));
        assert_eq!(
            listed(&missing(&r, &mapped)),
            ["Disc 1, Digital Media, 2 tracks", "2-2 Don’t Look Back"]
        );
        // Without a disc number, the first.
        let tracks = [local(1, &[("title", "Thaw")])];
        assert_eq!(map_tracks(&tracks, &r, None)[0], Some((0, 0, Via::Title)));
    }

    #[test]
    fn a_disc_with_a_count_and_no_tracklist_is_counted() {
        let mut r = release();
        r.media.push(
            serde_json::from_str(r#"{"position": 2, "format": "DVD-Video", "track-count": 5}"#)
                .unwrap(),
        );
        assert_eq!(summary(&r).track_count, 7);
        let tracks = album(&["Thaw", "Don't Look Back"], &[]);
        assert_eq!(lacking(&tracks, &r, None), ["Disc 2, DVD-Video, 5 tracks"]);
        // A disc it doesn't list makes the release bigger than the tracks it
        // lists, so numbers alone don't pair; with an empty disc they do.
        let numbered = [
            local(1, &[("track_number", "1"), ("disc_number", "1")]),
            local(2, &[("track_number", "2"), ("disc_number", "1")]),
        ];
        let with_disc = |json: &str| {
            let mut r = release();
            r.media.push(serde_json::from_str(json).unwrap());
            map_tracks(&numbered, &r, None)
        };
        let unlisted = with_disc(r#"{"position": 2, "track-count": 1}"#);
        assert!(unlisted.iter().all(|m| m.is_none()));
        let empty = with_disc(r#"{"position": 2, "track-count": 0}"#);
        assert!(empty.iter().all(|m| m.is_some()));
    }

    /// What `identify` found out about `tracks`: these releases, the first of
    /// them picked, with `known` fetched before.
    fn evidence(tracks: Vec<Local>, candidates: Vec<Candidate>, known: &[&Release]) -> Evidence {
        let known = known.iter().map(|r| {
            let value = Arc::new((*r).clone());
            (r.id.clone(), mb::Answer { value, saved: None })
        });
        Evidence {
            fingerprinted: tracks.len() as u32,
            recognized: tracks.len() as u32,
            tracks,
            auto_release: candidates.first().map(|c| c.id.clone()),
            candidates,
            swapped: None,
            method: Method::Acoustid,
            notes: Vec::new(),
            fresh: false,
            saved: None,
            releases: Mutex::new(known.collect()),
        }
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn an_unofficial_pick_is_replaced_by_the_official_release() {
        const PSEUDO: &str = "f109dcbc-6632-4ecb-b545-788e71605bf1";
        const OFFICIAL: &str = "398c02bd-5042-40e7-bbd5-abac7258deb7";
        let cache = LookupCache::in_memory();
        // One of two releases with the same recordings, linked to the other.
        let edition = |id, status, titles: [&str; 2], linked: serde_json::Value| -> Release {
            serde_json::from_value(json!({
                "id": id, "title": titles[0], "status": status, "relations": [linked],
                "media": [{"position": 1, "track-count": 2, "tracks": [
                    {"id": "t1", "position": 1, "title": titles[0], "recording": {"id": "rec-1"}},
                    {"id": "t2", "position": 2, "title": titles[1], "recording": {"id": "rec-2"}}
                ]}]
            }))
            .unwrap()
        };
        let mut official = edition(
            OFFICIAL,
            "Official",
            ["ルミナス", "フレンド"],
            json!({"type": "transl-tracklisting", "direction": "forward", "release": {"id": PSEUDO, "title": "Luminous"}}),
        );
        official.date = Some("2012-10-10".into());
        let pseudo = edition(
            PSEUDO,
            "Pseudo-Release",
            ["Luminous", "Friends"],
            json!({"type": "transl-tracklisting", "direction": "backward", "release": {"id": OFFICIAL, "title": "ルミナス"}}),
        );

        // An album whose best match is the first of `listed`.
        let find_official = |listed: &[&Release], others: &[&Release], tagged: Option<&str>| {
            let mut shared = vec![("album", "Luminous")];
            shared.extend(tagged.map(|id| ("mb_release_id", id)));
            let tracks = [("1", "rec-1"), ("2", "rec-2")].map(|(n, recording)| {
                let tags = [&shared[..], &[("track_number", n)]].concat();
                heard(local(1, &tags), &[(recording, 1.0)])
            });
            let candidates = listed.iter().map(|r| Candidate {
                matched: romanize::recordings(r).len() as u32,
                ..candidate(r)
            });
            let known = [listed, others].concat();
            let mut ev = evidence(tracks.into(), candidates.collect(), &known);
            ev.prefer_official(&cache).unwrap();
            ev
        };
        let suggested = |ev: &Evidence, id: &str, chosen, romanized: bool| {
            let options = romanized.then(romanize::Options::default);
            let split = Splitter::default();
            suggest(ev, &cache, id, chosen, options, &split, &|_| {}).unwrap()
        };
        let picked = |listed: &[&Release], tagged| {
            let ev = find_official(listed, &[], tagged);
            ev.auto_release().unwrap().to_string()
        };

        // Linked to the Official release, listed or not: that one is picked,
        // first in the list, and the pseudo-release romanizes its titles.
        for ev in [
            find_official(&[&pseudo, &official], &[], None),
            find_official(&[&pseudo], &[&official], None),
        ] {
            assert_eq!(ev.auto_release(), Some(OFFICIAL));
            for (romanized, title) in [(true, "Luminous"), (false, "ルミナス")] {
                let got = suggested(&ev, OFFICIAL, false, romanized);
                assert_eq!(got.release.unwrap().id, OFFICIAL);
                assert_eq!(find(&got.tracks[0], "title").unwrap().value, title);
                assert!(got.notes[0].contains("marked pseudo-release"));
            }
            // The other one picked by hand is kept, and the Official release
            // stays listed.
            let got = suggested(&ev, PSEUDO, true, true);
            assert_eq!(got.release.unwrap().id, PSEUDO);
            assert!(got.notes.is_empty());
            let ids: Vec<&str> = got.candidates.iter().map(|c| c.id.as_str()).collect();
            assert_eq!(ids, [OFFICIAL, PSEUDO]);
        }

        // Named by the album's own tags, it's kept.
        assert_eq!(picked(&[&pseudo, &official], Some(PSEUDO)), PSEUDO);

        // Not linked: an Official release with the same recordings, whatever
        // the first one's status, but no other bootleg.
        let unlinked = |r: &Release, id: &str, status: &str| Release {
            id: id.into(),
            status: Some(status.into()),
            relations: Vec::new(),
            ..r.clone()
        };
        let official_alone = unlinked(&official, OFFICIAL, "Official");
        let bootleg = unlinked(&official, "bootleg", "Bootleg");
        for status in ["Pseudo-Release", "Withdrawn"] {
            let first = unlinked(&pseudo, PSEUDO, status);
            let ev = find_official(&[&first, &bootleg, &official_alone], &[], None);
            assert_eq!(ev.auto_release(), Some(OFFICIAL));
            let got = suggested(&ev, OFFICIAL, false, true);
            assert_eq!(find(&got.tracks[0], "title").unwrap().value, "Luminous");
        }

        // Of several linked, the best match with as many tracks.
        let mut deluxe = unlinked(&official, "deluxe", "Official");
        deluxe.media.extend(official.media.clone());
        let reissue = unlinked(&official, "reissue", "Official");
        let mut several = pseudo.clone();
        for r in [&reissue, &deluxe] {
            let mut link = pseudo.relations[0].clone();
            link.release.as_mut().unwrap().id = r.id.clone();
            several.relations.insert(0, link);
        }
        let mut undated = official.clone();
        undated.date = None;
        let listed = [&several, &deluxe, &undated, &reissue];
        assert_eq!(picked(&listed, None), OFFICIAL);

        // Linked to another pseudo-release, with Official ones listed that have
        // another B-side or other recordings: nothing better.
        let other = unlinked(&pseudo, "other", "Pseudo-Release");
        let mut astray = pseudo.clone();
        astray.relations[0].release.as_mut().unwrap().id = other.id.clone();
        let mut single = official_alone.clone();
        single.media[0].tracks[1].recording = None;
        let mut unrelated = unlinked(&official, "unrelated", "Official");
        for t in &mut unrelated.media[0].tracks {
            t.recording.as_mut().unwrap().id.push_str("-other");
        }
        assert_eq!(
            picked(&[&astray, &other, &single, &unrelated], None),
            PSEUDO
        );

        // The linked release can't be fetched: a listed one romanizes instead.
        let latin = unlinked(&pseudo, "latin", "Official");
        let ev = find_official(&[&official, &latin], &[], None);
        let got = suggested(&ev, OFFICIAL, false, true);
        assert_eq!(find(&got.tracks[0], "title").unwrap().value, "Luminous");
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn sparse_single_track_acoustid_hit_is_not_trusted_or_auto_selected() {
        let split = Splitter::new(";", &[]);
        // 11-track compilation ("Athenarium"): track 4 ("YUC'e") matches an
        // unrelated 11-track solo album ("Future Cαke"), track 8 matches a VA
        // compilation, and the other 9 tracks have no linked MB recordings.
        let mut solo = rec("YUC'e", &[("future-cake", 11)]);
        solo["releases"][0]["title"] = json!("Future Cαke");
        let mut results = vec![Vec::new(); 11];
        results[3] = hit(0.99, json!([solo]));
        results[7] = hit(0.98, json!([rec("Someone", &[("va-comp", 22)])]));
        let shared = [
            ("album", "Athenarium"),
            ("album_artist", "Silence Records × NIZI-RINGO"),
            ("artist", "Other Artist"),
        ];
        let mut tracks = album(&[""; 11], &shared);
        tracks[3].values.insert("artist".into(), "YUC'e".into());

        let (candidates, trusted) = audio_candidates(&tracks, &results, &split);
        assert!(!trusted, "1 of 11 tracks must not be trusted");
        let best = &candidates[0];
        assert_eq!((best.id.as_str(), best.matched), ("future-cake", 1));
        assert!(
            !should_auto_select(&tracks, Method::Acoustid, trusted, best),
            "unrelated 1-of-11 candidate must not be auto-selected"
        );

        // Even a 3-track album with only 1 matched track isn't trusted; a
        // 2-track single with 1 (50%) is, and so are 2 distinct agreeing
        // tracks on an 11-track album.
        let mut again = solo.clone();
        again["id"] = json!("rec-2");
        let mut two_hits = results.clone();
        two_hits[4] = hit(0.99, json!([again]));
        for (tracks, results, trust) in [
            (&tracks[..3], &results[3..6], false),
            (&tracks[..2], &results[3..5], true),
            (&tracks[..], &two_hits[..], true),
        ] {
            let (found, trusted) = audio_candidates(tracks, results, &split);
            assert_eq!((found[0].id.as_str(), trusted), ("future-cake", trust));
        }

        // Corroboration via tag method, album title, or mb_release_id allows auto-select.
        assert!(should_auto_select(&tracks, Method::Tags, false, best));
        for tag in [("album", "Future Cαke"), ("mb_release_id", "future-cake")] {
            let tagged = vec![local(1, &[tag]); 11];
            assert!(should_auto_select(&tagged, Method::Acoustid, false, best));
        }

        // With none picked they stay listed, and one can be picked by hand.
        let fetched = Release {
            id: "future-cake".into(),
            ..release()
        };
        let ev = Evidence {
            auto_release: None,
            ..evidence(tracks, candidates, &[&fetched])
        };
        assert_eq!(ev.auto_release(), None);
        let unmatched = ev.unmatched();
        assert!(unmatched.release.is_none());
        assert_eq!(unmatched.candidates.len(), 2);
        let cache = LookupCache::in_memory();
        let manual = suggest(&ev, &cache, "future-cake", true, None, &split, &|_| {}).unwrap();
        // Its entry then says what the release does, not AcoustID's copy.
        let (entry, picked) = (&manual.candidates[0], manual.release.unwrap());
        assert_eq!((&entry.id, entry.matched), (&picked.id, 1));
        assert_eq!(entry.track_count, Some(picked.track_count));
        assert_eq!(
            (&entry.date, &entry.country, &entry.format),
            (&picked.date, &picked.country, &picked.format)
        );
    }

    /// A release of discs with these tracks, each a title and a recording.
    fn discs(discs: &[&[(&str, &str)]]) -> Release {
        let media = discs.iter().zip(1..).map(|(tracks, disc)| {
            let tracks = tracks.iter().zip(1..).map(|((title, recording), n)| {
                json!({"id": format!("d{disc}t{n}"), "position": n, "title": title, "recording": {"id": recording}})
            });
            let tracks: Vec<_> = tracks.collect();
            json!({"position": disc, "track-count": tracks.len(), "tracks": tracks})
        });
        let media: Vec<_> = media.collect();
        serde_json::from_value(json!({"id": "r", "title": "Album", "media": media})).unwrap()
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn map_tracks_pairs_by_number_unless_a_match_contradicts_it() {
        use Via::{Acoustid, Position, Title};
        let four_track = discs(&[&[
            ("Song A", "r1"),
            ("Song B", "r2"),
            ("Song C", "r3"),
            ("戦国HOP", "r4"),
        ]]);
        // `tracks`, with these heard as a recording.
        let with = |mut tracks: Vec<Local>, hits: &[(usize, &str)]| {
            for (i, recording) in hits {
                tracks[*i] = heard(tracks[*i].clone(), &[(recording, 0.99)]);
            }
            tracks
        };

        // 1. Track 2 is heard as the release's track 4: tracks 1, 3 and 4 don't
        // pair by number. The same title still pairs track 3.
        let tracks = album(&["YouMe", "戦国HOP", "Song C", "Hare"], &[]);
        assert_eq!(
            map_tracks(&with(tracks, &[(1, "r4")]), &four_track, None),
            [None, Some((0, 3, Acoustid)), Some((0, 2, Title)), None]
        );
        // 2. A lone hit in its place: the rest pair by number, whatever their
        // titles.
        let tracks = album(&["YouMe", "-Yashiro-", "羽衣乃舞", "戦国HOP"], &[]);
        assert_eq!(
            map_tracks(&with(tracks.clone(), &[(3, "r4")]), &four_track, None),
            [
                Some((0, 0, Position)),
                Some((0, 1, Position)),
                Some((0, 2, Position)),
                Some((0, 3, Acoustid))
            ]
        );
        // 3. Two in their place and one not: most agree, so the remaining
        // track still pairs by number.
        let mut tracks = with(tracks, &[(0, "r1"), (1, "r3"), (3, "r4")]);
        tracks[2].track = Some(2);
        tracks[2].values.insert("track_number".into(), "2".into());
        assert_eq!(
            map_tracks(&tracks, &four_track, None),
            [
                Some((0, 0, Acoustid)),
                Some((0, 2, Acoustid)),
                Some((0, 1, Position)),
                Some((0, 3, Acoustid))
            ]
        );

        // 4. The right number on another disc is no match for the numbering.
        let multi = discs(&[
            &[("D1T1", "r1"), ("D1T2", "r2")],
            &[("D2T1", "r3"), ("D2T2", "r4")],
        ]);
        let tracks = [
            album(&["", ""], &[("disc_number", "1")]),
            album(&["", ""], &[("disc_number", "2")]),
        ]
        .concat();
        assert_eq!(
            map_tracks(&with(tracks.clone(), &[(0, "r3")]), &multi, None),
            [Some((1, 0, Acoustid)), None, None, None]
        );
        assert_eq!(
            map_tracks(&with(tracks, &[(0, "r1")]), &multi, None),
            [
                Some((0, 0, Acoustid)),
                Some((0, 1, Position)),
                Some((1, 0, Position)),
                Some((1, 1, Position))
            ]
        );
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn other_artist_flags_compilation_when_most_tracks_disagree() {
        let mut solo = discs(&[&[("A", "r1"), ("B", "r2"), ("C", "r3"), ("D", "r4")]]);
        let credit = json!([{"name": "YUC'e", "artist": {"id": "y"}}]);
        solo.artist_credit = serde_json::from_value(credit).unwrap();
        for t in &mut solo.media[0].tracks {
            t.artist_credit = solo.artist_credit.clone();
        }
        let mut mapped = [0, 1, 2, 3].map(|t| Some((0, t, Via::Position)));
        mapped[3] = Some((0, 3, Via::Acoustid));
        let flagged = |artists: [&str; 4]| {
            let tracks = artists.map(|artist| {
                local(
                    1,
                    &[("album_artist", "Silence Records"), ("artist", artist)],
                )
            });
            other_artist(&tracks, &solo, &solo, &mapped, &Splitter::new(";", &[]))
        };
        // 1 track agrees ("YUC'e"), 3 tracks disagree -> flagged.
        let most = flagged(["enzo underworld", "banshi", "Tanchiky", "YUC'e"]);
        assert_eq!(most.as_deref(), Some("YUC'e"));
        // Half agreeing (2 of 4) is not flagged.
        assert_eq!(flagged(["YUC'e", "banshi", "Tanchiky", "YUC'e"]), None);
    }

    // Bugs caught: 0, False positives: 2
    #[test]
    fn map_tracks_resolves_acoustid_recording_collisions_without_stealing() {
        use Via::{Acoustid, Isrc, Position};
        let main: &[_] = &[
            ("やっぱり雨は降るんだね", "rec-1"),
            ("夏浅し", "rec-2"),
            ("風薫る空の下", "rec-3"),
        ];
        let bonus: &[_] = &[("やっぱり雨は降るんだね acoustic arrange ver.", "rec-ac1")];
        let one_disc = discs(&[main]);

        // The bonus track is numbered 1 without a disc, and AcoustID returns
        // both its true recording (rec-ac1) and a colliding one (rec-3).
        let mut tracks = album(&["やっぱり雨は降るんだね Acoustic arrange ver."], &[]);
        tracks[0] = heard(tracks[0].clone(), &[("rec-ac1", 1.0), ("rec-3", 1.0)]);
        let titles = ["やっぱり雨は降るんだね", "夏浅し", "風薫る空の下"];
        for (track, (_, recording)) in album(&titles, &[]).into_iter().zip(main) {
            tracks.push(heard(track, &[(recording, 1.0)]));
        }
        // 1. On the 2-disc release, it must take disc 2's track, and track 3
        // keep disc 1's.
        assert_eq!(
            map_tracks(&tracks, &discs(&[main, bonus]), None),
            [(1, 0), (0, 0), (0, 1), (0, 2)].map(|(disc, t)| Some((disc, t, Acoustid)))
        );
        // 2. On the 1-disc release, track 3 still keeps its place and the bonus
        // track stays unpaired.
        assert_eq!(
            map_tracks(&tracks, &one_disc, None),
            [
                None,
                Some((0, 0, Acoustid)),
                Some((0, 1, Acoustid)),
                Some((0, 2, Acoustid))
            ]
        );

        // 3. Without tags, a track with one recording goes before one with two.
        let untagged = [
            heard(local(1, &[]), &[("rec-1", 1.0), ("rec-2", 1.0)]),
            heard(local(2, &[]), &[("rec-1", 1.0)]),
        ];
        assert_eq!(
            map_tracks(&untagged, &one_disc, None),
            [Some((0, 1, Acoustid)), Some((0, 0, Acoustid))]
        );
        // 4. With nothing else to go by, a track takes the slot it scores higher on.
        let weighted = [heard(local(1, &[]), &[("rec-1", 0.7), ("rec-2", 0.98)])];
        assert_eq!(
            map_tracks(&weighted, &one_disc, None),
            [Some((0, 1, Acoustid))]
        );

        // 5. Of two heard as one recording, the same title beats the right number.
        let titled = [("title", "やっぱり雨は降るんだね"), ("track_number", "3")];
        let alike = [
            heard(local(1, &[("track_number", "1")]), &[("rec-1", 1.0)]),
            heard(local(2, &titled), &[("rec-1", 1.0)]),
        ];
        assert_eq!(
            map_tracks(&alike, &one_disc, None),
            [None, Some((0, 0, Acoustid))]
        );

        // 6. Of two tracks with one ISRC, the better-fitting one keeps its slot.
        let mut r = release();
        r.media[0].tracks[0].recording.as_mut().unwrap().isrcs = vec!["SEABC1500002".into()];
        let tracks = album(&["Bonus", "Don’t Look Back"], &[("isrc", "SEABC1500001")]);
        assert_eq!(
            map_tracks(&tracks, &r, None),
            [Some((0, 0, Position)), Some((0, 1, Isrc))]
        );
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn audio_candidates_deduplicates_colliding_slots_and_keeps_reprises() {
        // A release of `n` tracks with the recording at these positions on `disc`.
        let on = |id: &str, n: u32, disc: u32, at: &[u32]| {
            let tracks: Vec<_> = at.iter().map(|t| json!({"position": t})).collect();
            json!({"id": id, "title": "Album", "track_count": n,
                "mediums": [{"position": disc, "tracks": tracks}]})
        };
        let rec = |id: &str, releases: serde_json::Value| json!({"id": id, "artists": [{"name": "TUYU"}], "releases": releases});
        let first = rec(
            "rec-1",
            json!([on("two", 2, 1, &[1]), on("three", 3, 1, &[1])]),
        );
        let second = rec(
            "rec-2",
            json!([on("two", 2, 1, &[2]), on("three", 3, 1, &[2])]),
        );
        let bonus = rec("rec-ac1", json!([on("three", 3, 2, &[1])]));
        // The bonus track, on disc 2 of "three", is also heard as track 2.
        let results = [
            hit(1.0, json!([bonus, second])),
            hit(1.0, json!([first])),
            hit(1.0, json!([second])),
        ];
        let tags = [("artist", "TUYU"), ("album", "Album")];
        let tracks = [1, 2, 3].map(|n| local(n, &tags));
        let split = Splitter::default();
        let (found, trusted) = audio_candidates(&tracks, &results, &split);
        assert!(trusted);
        assert_eq!((found[0].id.as_str(), found[0].matched), ("three", 3));
        // Must count at most 2 distinct matched slots on a 2-track release, never 3.
        let two = found.iter().find(|c| c.id == "two").unwrap();
        assert_eq!(two.matched, 2);

        // Reprise: one recording appearing at two distinct track positions counts both.
        let reprise = rec("rec-reprise", json!([on("reprise", 2, 1, &[1, 2])]));
        let results = [hit(1.0, json!([reprise])), hit(1.0, json!([reprise]))];
        let (found, trusted) = audio_candidates(&tracks[..2], &results, &split);
        assert!(trusted);
        assert_eq!(found[0].matched, 2);
    }
}
