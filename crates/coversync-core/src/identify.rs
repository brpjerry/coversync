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

impl Method {
    /// What the album was matched by, for notes: "matched by its …".
    fn by(self) -> &'static str {
        match self {
            Method::Barcode => "barcode",
            Method::Isrc => "ISRCs",
            _ => "title and artist",
        }
    }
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

#[derive(Debug, Clone, Serialize)]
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
#[derive(Debug, Clone, Serialize)]
pub struct Romanization {
    /// The suggestions are romanized (otherwise in the original script).
    pub applied: bool,
    /// People's names from Chinese, Japanese or Korean put the family name first.
    pub family_first: bool,
    /// The release whose Latin track titles were used, if one was.
    pub tracklist: Option<Tracklist>,
    /// Album, disc and track titles romanized; 0 when not applied.
    pub titles: u32,
    /// Artist and label names romanized.
    pub names: u32,
    /// Titles and names MusicBrainz has nothing Latin for.
    pub left: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct Tracklist {
    pub id: String,
    pub title: String,
    /// An English translation rather than a transliteration.
    pub translated: bool,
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

/// One of the release's tracks that none of the album's was paired with.
#[derive(Debug, Clone, Serialize)]
pub struct ReleaseTrack {
    /// As a paired track's is given, e.g. "3" or "2-3" (disc 2).
    pub position: String,
    pub title: String,
    pub length_ms: Option<u64>,
}

/// One of the release's discs that none of the album's tracks were paired
/// with: a disc the album doesn't have, or a DVD it couldn't.
#[derive(Debug, Clone, Serialize)]
pub struct ReleaseDisc {
    pub position: u32,
    /// e.g. "CD" or "DVD-Video".
    pub format: Option<String>,
    pub title: Option<String>,
    pub tracks: u32,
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
    /// The release's tracks that none of the album's were paired with: what
    /// the album lacks if it's this release (or tracks it has that weren't
    /// recognized). A disc with none paired is in `missing_discs` instead.
    /// Both are empty when no track was paired at all.
    pub missing: Vec<ReleaseTrack>,
    pub missing_discs: Vec<ReleaseDisc>,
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
    /// Note shown only when no release is selected (weak candidates kept for
    /// manual selection).
    unmatched_note: Option<String>,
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
        let mut notes = self.notes.clone();
        if let Some(note) = &self.unmatched_note {
            notes.push(note.clone());
        }
        Identification {
            method: self.method,
            release: None,
            candidates: self.candidates.clone(),
            fingerprinted: self.fingerprinted,
            recognized: self.recognized,
            tracks: Vec::new(),
            missing: Vec::new(),
            missing_discs: Vec::new(),
            notes,
            romanization: None,
            saved: self.saved,
            other_artist: None,
        }
    }
    fn release(&self, cache: Option<&LookupCache>, id: &str) -> Result<mb::Answer<Arc<Release>>> {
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
    /// the candidates sharing its recordings.
    fn tracklist(
        &self,
        cache: Option<&LookupCache>,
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
            .map(|c| c.id.clone())
            .take(2);
        let ids: Vec<String> = if linked.is_empty() {
            others.collect()
        } else {
            linked
        };
        ids.iter().take(3).find_map(|id| {
            let list = self
                .release(cache, id)
                .inspect_err(|e| tracing::warn!("tracklist {id}: {e}"))
                .ok()?;
            romanize::is_tracklist_for(&list.value, release).then_some(list)
        })
    }

    /// Replace an automatically picked MusicBrainz release with an undesirable
    /// status (Pseudo-Release, Withdrawn, Bootleg, Promotion, Cancelled, or
    /// Expunged) with an official release it transliterates/translates, or a
    /// candidate holding the same recordings (trying at most 3 candidates to
    /// bound MusicBrainz requests).
    fn resolve_official(
        &self,
        cache: Option<&LookupCache>,
        source: &Release,
    ) -> Option<mb::Answer<Arc<Release>>> {
        let source_tracks: u32 = source.media.iter().map(Medium::size).sum();
        let linked = if is_pseudo(source) {
            romanize::linked_originals(source)
        } else {
            Vec::new()
        };
        let linked_set: HashSet<&str> = linked.iter().map(String::as_str).collect();
        let top_matched = self
            .candidates
            .iter()
            .find(|c| c.id == source.id)
            .map(|c| c.matched);

        let mut order: Vec<(String, bool)> = Vec::new();
        let mut seen: HashSet<String> = HashSet::from([source.id.clone()]);
        let mut push = |id: &str, is_linked: bool| {
            if seen.insert(id.to_string()) {
                order.push((id.to_string(), is_linked));
            }
        };
        for c in &self.candidates {
            if linked_set.contains(c.id.as_str())
                && (source_tracks == 0 || c.track_count == Some(source_tracks))
            {
                push(&c.id, true);
            }
        }
        for c in &self.candidates {
            if linked_set.contains(c.id.as_str()) {
                push(&c.id, true);
            }
        }
        for id in &linked {
            push(id, true);
        }
        // Dated candidates first: undated ones are often pseudo-releases.
        for dated in [true, false] {
            for c in &self.candidates {
                let same_match = top_matched.is_none_or(|m| c.matched == m);
                let same_count = source_tracks > 0 && c.track_count == Some(source_tracks);
                if c.date.is_some() == dated && same_match && same_count {
                    push(&c.id, false);
                }
            }
        }

        order.into_iter().take(3).find_map(|(id, is_linked)| {
            let found = self
                .release(cache, &id)
                .inspect_err(|e| tracing::warn!("official release {id}: {e}"))
                .ok()?;
            if is_undesirable_status(&found.value) {
                return None;
            }
            let total: u32 = found.value.media.iter().map(Medium::size).sum();
            let listed: u32 = found
                .value
                .media
                .iter()
                .map(|m| m.tracks.len() as u32)
                .sum();
            let same_tracks =
                source_tracks > 0 && (total == source_tracks || listed == source_tracks);
            let overlap = shares_recordings(source, &found.value);
            let ok = if is_linked {
                overlap || same_tracks
            } else {
                overlap
            };
            ok.then_some(found)
        })
    }

    /// Move `picked_id` to the front of `candidates` (inserting a summary from
    /// `releases` if it wasn't listed yet) and make it `auto_release`, so
    /// subsequent automatic re-suggests (such as toggling Prefer English) stay
    /// on the resolved release.
    fn promote_candidate(&mut self, picked_id: &str) {
        self.auto_release = Some(picked_id.to_string());
        if let Some(pos) = self.candidates.iter().position(|c| c.id == picked_id) {
            if pos > 0 {
                let entry = self.candidates.remove(pos);
                self.candidates.insert(0, entry);
            }
        } else if let Some(cached) = self
            .releases
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(picked_id)
            .cloned()
        {
            self.candidates.insert(0, summary_candidate(&cached.value));
            self.candidates.truncate(MAX_CANDIDATES);
        }
    }
}

fn is_pseudo(release: &Release) -> bool {
    release
        .status
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("Pseudo-Release"))
}

fn is_undesirable_status(release: &Release) -> bool {
    release.status.as_deref().is_some_and(|s| {
        s.eq_ignore_ascii_case("Pseudo-Release")
            || s.eq_ignore_ascii_case("Withdrawn")
            || s.eq_ignore_ascii_case("Bootleg")
            || s.eq_ignore_ascii_case("Promotion")
            || s.eq_ignore_ascii_case("Cancelled")
            || s.eq_ignore_ascii_case("Expunged")
    })
}

fn shares_recordings(a: &Release, b: &Release) -> bool {
    let target = romanize::recordings(b);
    let shared = romanize::recordings(a).intersection(&target).count();
    !target.is_empty() && shared * 2 >= target.len()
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
fn title_key(v: &str) -> String {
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
    /// Local track index -> best match score, in track order so equal
    /// releases' scores add up to exactly the same total.
    scores: BTreeMap<usize, f64>,
    /// As AcoustID credits the first recording found on it.
    credit: Option<String>,
    /// The best score of a local track's recordings on it credited to its
    /// own artist, by track.
    same: BTreeMap<usize, f64>,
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

    /// `recognized`: tracks AcoustID linked to recordings at all.
    fn rank(&self, tracks: &[Local], recognized: usize) -> f64 {
        let n = tracks.len() as f64;
        let cap = self.matched_count();
        // A recording here credited to its track's own artist counts more
        // (see [`SAME_ARTIST`]); on a release holding at least half the
        // recognized tracks, in the track count bonus's units, so however
        // few were recognized, agreeing ones outweigh an exact count.
        let bonus = if cap * 2 >= recognized {
            SAME_ARTIST * n / recognized.max(1) as f64
        } else {
            SAME_ARTIST
        };
        // Each track by its best recording here, counting the bonus; the
        // bonuses added after, so equal releases still add up exactly alike.
        let mut contributions: Vec<(f64, bool)> = self
            .scores
            .iter()
            .map(|(i, best)| match self.same.get(i) {
                Some(s) if s + bonus > *best => (*s, true),
                _ => (*best, false),
            })
            .collect();
        if contributions.len() > cap {
            let total = |&(s, eq): &(f64, bool)| s + if eq { bonus } else { 0.0 };
            contributions.sort_by(|a, b| total(b).total_cmp(&total(a)));
            contributions.truncate(cap);
        }
        let mut agreeing = 0;
        let mut score = 0.0;
        for (s, eq) in contributions {
            score += s;
            if eq {
                agreeing += 1;
            }
        }
        score += bonus * agreeing as f64;
        match self.release.track_count {
            Some(c) if c as f64 == n => score += 0.5 * n,
            Some(c) => score -= (c as f64 - n).abs().min(n) * 0.1,
            None => {}
        }
        let album = consensus(tracks, "album").map(title_key);
        if album.is_some() && album == self.release.title.as_deref().map(title_key) {
            score += 0.2 * n;
        }
        let year_now = consensus(tracks, "date").and_then(year);
        if year_now.is_some() && year_now == self.release.date.as_ref().and_then(|d| d.year) {
            score += 0.1 * n;
        }
        if consensus(tracks, "mb_release_id") == Some(self.release.id.as_str()) {
            score += n;
        }
        score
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
        .filter(|r| {
            r.iter()
                .any(|x| x.score >= MIN_SCORE && !x.recordings.is_empty())
        })
        .count();
    let mut tallies: HashMap<&str, Tally> = HashMap::new();
    for (i, found) in results.iter().enumerate() {
        for result in found.iter().filter(|r| r.score >= MIN_SCORE) {
            for rec in &result.recordings {
                let credit = printed(&rec.artists);
                let names =
                    credited_names(rec.artists.iter().map(|a| a.name.as_str()), &credit, split);
                let same = own.get(i).is_some_and(|own| credited_to(own, &names));
                for release in &rec.releases {
                    let tally = tallies.entry(release.id.as_str()).or_insert(Tally {
                        release,
                        scores: BTreeMap::new(),
                        credit: None,
                        same: BTreeMap::new(),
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
                    if same {
                        let best = tally.same.entry(i).or_default();
                        *best = best.max(result.score);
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
                    *best = best.max(result.score);
                }
            }
        }
    }
    let mut ranked: Vec<(f64, &Tally)> = tallies
        .values()
        .map(|t| (t.rank(tracks, recognized), t))
        .collect();
    ranked.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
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
    /// What the album was searched by, for the note when nothing was found.
    by: Vec<&'static str>,
}

fn search_candidate(r: Release) -> Candidate {
    Candidate {
        artist: Some(mb::credit_name(&r.artist_credit)).filter(|a| !a.is_empty()),
        format: format_summary(r.media.iter().map(|m| m.format.as_deref())),
        date: r.date.filter(|d| !d.is_empty()),
        country: r.country,
        track_count: r.track_count,
        matched: 0,
        title: r.title,
        id: r.id,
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
            (rank, (score, search_candidate(r)))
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
/// album's ISRCs each holds (100: all of them).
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

/// An extra search that failed finds nothing; the title search still runs.
fn or_nothing<T>(what: &str, res: Result<mb::Answer<Vec<T>>>) -> mb::Answer<Vec<T>> {
    res.unwrap_or_else(|e| {
        tracing::warn!("{what}: {e}");
        mb::Answer {
            value: Vec::new(),
            saved: None,
        }
    })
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
    let n = tracks.len() as u32;
    let laid_out = |found: &[(u32, Candidate)]| found.iter().any(|(_, c)| c.track_count == Some(n));
    let mut saved = None;
    let mut by = Vec::new();
    let done = |method, found, by, saved| {
        Ok(mb::Answer {
            value: Searched { method, found, by },
            saved,
        })
    };
    // The barcode's releases with fewer tracks than the album: perhaps
    // another edition sharing it, so the title search has a say.
    let mut by_barcode = Vec::new();
    if let Some(code) = barcode {
        by.push("barcode");
        let res = or_nothing("barcode search", client.search_barcode(code));
        saved = oldest(saved, res.saved);
        let mut found = well_matched(tracks, res.value);
        // The product the files came from, even with tracks missing here
        // (one disc of two, say).
        let holds_all = |c: &Candidate| c.track_count.is_none_or(|t| t >= n);
        if found.iter().any(|(_, c)| holds_all(c)) {
            // Ahead of an edition sharing the barcode with fewer tracks.
            found.sort_by_key(|(_, c)| !holds_all(c));
            return done(Method::Barcode, found, by, saved);
        }
        by_barcode = found;
    }
    // Releases holding under half of the ISRCs: kept, behind the rest.
    let mut few_isrcs = Vec::new();
    // The first few place an album; releases are scored by those sent.
    let isrcs: BTreeMap<String, Vec<usize>> = isrcs(tracks).into_iter().take(MAX_ISRCS).collect();
    if !isrcs.is_empty() {
        by.push("ISRC");
        let codes: Vec<&str> = isrcs.keys().map(String::as_str).collect();
        let res = or_nothing("ISRC search", client.search_isrcs(&codes));
        saved = oldest(saved, res.saved);
        let mut found = isrc_candidates(tracks, &isrcs, res.value);
        // At least half of them on one release: that's the album.
        if found.first().is_some_and(|(share, _)| *share >= 50) {
            found.append(&mut by_barcode);
            return done(Method::Isrc, found, by, saved);
        }
        few_isrcs = found;
    }
    let mut found = Vec::new();
    if let Some(album) = consensus(tracks, "album") {
        by.push("title and artist");
        let artist = consensus(tracks, "album_artist").or_else(|| consensus(tracks, "artist"));
        let search = match client.search_releases(album, artist) {
            Ok(search) => search,
            // With something found already, a failed search finds nothing.
            Err(e) if !by_barcode.is_empty() || !few_isrcs.is_empty() => {
                or_nothing("title search", Err(e))
            }
            Err(e) => return Err(e),
        };
        saved = oldest(saved, search.saved);
        found = well_matched(tracks, search.value);
        if let (true, Some(artist)) = (found.is_empty(), artist) {
            // That matched artists by name, so "Ushio Reira" missed 汐れいら,
            // whose sort name it is, and compound credits like
            // "Kanata; Kanemoto Hisako" missed 金元寿子. Look up the artist
            // (and individual parts of a split credit) by sort name and alias
            // too, and search by the resolved artist ids.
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
                let artists = or_nothing("artist search", client.search_artists(query));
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
                let id_refs: Vec<&str> = alias_ids.iter().map(String::as_str).collect();
                let search = client.search_releases_by(album, &id_refs);
                let search = or_nothing("release search by artist", search);
                saved = oldest(saved, search.saved);
                found = well_matched(tracks, search.value);
            }
            // Nearly any words match some Various Artists compilation.
            all_ids.retain(|id| id != mb::VARIOUS_ARTISTS);
            if found.is_empty() && !all_ids.is_empty() {
                let id_refs: Vec<&str> = all_ids.iter().map(String::as_str).collect();
                let search = client.search_releases_by_terms(album, &id_refs);
                let mut search = or_nothing("release term search by artist", search);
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
    // The title search's releases first if one is laid out like the album,
    // else the barcode's; releases with a few of the ISRCs come last.
    let method = if !by_barcode.is_empty() && !laid_out(&found) {
        by_barcode.append(&mut found);
        found = by_barcode;
        Method::Barcode
    } else {
        found.append(&mut by_barcode);
        if found.is_empty() && !few_isrcs.is_empty() {
            Method::Isrc
        } else {
            Method::Tags
        }
    };
    found.append(&mut few_isrcs);
    done(method, found, by, saved)
}

/// "a", "a and b", "a, b, and c".
fn listed(items: &[&str]) -> String {
    match items {
        [] => String::new(),
        [one] => one.to_string(),
        [a, b] => format!("{a} and {b}"),
        [rest @ .., last] => format!("{}, and {last}", rest.join(", ")),
    }
}

/// Read, fingerprint and look up `album_id`, then suggest tags from the
/// release that fits best. `key` is the AcoustID API key; without it (or
/// fpcalc) the album is matched by its tags alone. Lookups made before are
/// answered from `client`'s cache unless it asks for fresh ones.
pub fn identify(
    lib: &Library,
    client: mb::Client,
    album_id: &str,
    key: Option<&str>,
    romanize: Option<romanize::Options>,
    split: &Splitter,
    step: &(dyn Fn(Step) + Sync),
) -> Result<(Evidence, Identification)> {
    let detail = lib.album(album_id)?.ok_or(Error::NotFound)?;
    let n = detail.tracks.len() as u32;
    step(Step {
        stage: Stage::Reading,
        done: 0,
        total: n,
    });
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
            step(Step {
                stage: Stage::Fingerprinting,
                done: 0,
                total: n,
            });
            let prints: Vec<Option<Fingerprint>> = read
                .par_iter()
                .map(|t| {
                    let print = fingerprint(&t.path)
                        .inspect_err(|e| tracing::warn!("fingerprint: {e}"))
                        .ok();
                    step(Step {
                        stage: Stage::Fingerprinting,
                        done: done.fetch_add(1, Ordering::Relaxed) + 1,
                        total: n,
                    });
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
            step(Step {
                stage: Stage::Acoustid,
                done: 0,
                total: fingerprinted,
            });
            let prints: Vec<(u32, &str)> = sent.iter().map(|(_, d, f)| (*d, *f)).collect();
            let found = client.lookup(key, &prints)?;
            saved = found.saved;
            for ((i, _, _), found) in sent.iter().zip(found.value) {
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
        for result in found.iter().filter(|r| r.score >= MIN_SCORE) {
            for rec in &result.recordings {
                track
                    .recordings
                    .push((rec.id.clone(), result.id.clone(), result.score));
            }
        }
    }
    let recognized = tracks.iter().filter(|t| !t.recordings.is_empty()).count() as u32;

    let mut searched = Vec::new();
    let (audio, trusted) = audio_candidates(&tracks, &results, split);
    let complete = |c: &Candidate| c.track_count == Some(n);
    let mut method = Method::Acoustid;
    let mut candidates = audio;
    // A search by title helps when the fingerprints don't settle it, or
    // point to a release with other tracks too (a box set, a compilation).
    if !trusted || !candidates.first().is_some_and(complete) {
        step(Step {
            stage: Stage::Searching,
            done: 0,
            total: 1,
        });
        // The barcode, or the UPC some stores tag files with instead.
        let barcode = consensus(&tracks, "barcode")
            .and_then(as_barcode)
            .or_else(|| {
                read.first()
                    .and_then(|t| tags::upc(&t.path))
                    .as_deref()
                    .and_then(as_barcode)
            });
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
                by,
            } = search.value;
            searched = by;
            let exact = tagged
                .iter()
                .position(|(score, c)| *score == 100 && complete(c));
            if !trusted && !tagged.is_empty() {
                let how = found_by.by();
                if fingerprinted > 0 {
                    notes.push(if recognized == 0 {
                        format!("AcoustID didn't recognize these tracks, so the album was matched by {how}.")
                    } else {
                        format!("AcoustID recognized only {recognized} of {n} tracks without matching a single release, so the album was matched by {how}.")
                    });
                }
                method = found_by;
                let audio = std::mem::take(&mut candidates);
                candidates = tagged.into_iter().map(|(_, c)| c).chain(audio).collect();
            } else if let (true, Some(i)) = (trusted, exact) {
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
    if candidates.is_empty() {
        let by = listed(&searched);
        notes.push(if recognized > 0 {
            "AcoustID recognized these tracks, but they aren't linked to any release.".into()
        } else if searched.is_empty() {
            "Album has no title, barcode, or ISRCs to search MusicBrainz.".into()
        } else if fingerprinted > 0 {
            format!("No match found via AcoustID or MusicBrainz search by {by}.")
        } else {
            format!("MusicBrainz search by {by} returned no results.")
        });
    }
    let mut seen = HashSet::new();
    candidates.retain(|c| seen.insert(c.id.clone()));
    candidates.truncate(MAX_CANDIDATES);

    let auto_release = candidates
        .first()
        .filter(|best| should_auto_select(&tracks, method, trusted, best))
        .map(|best| best.id.clone());
    let unmatched_note = (auto_release.is_none() && !candidates.is_empty())
        .then(|| build_unmatched_note(&candidates, n, &searched));

    let mut evidence = Evidence {
        tracks,
        candidates,
        auto_release,
        unmatched_note,
        method,
        fingerprinted,
        recognized,
        notes,
        fresh: client.fresh,
        saved,
        releases: Mutex::default(),
    };
    let result = match evidence.auto_release.clone() {
        Some(best_id) => {
            let result = suggest(
                &evidence,
                client.cache,
                &best_id,
                false,
                romanize,
                split,
                step,
            )?;
            if let Some(picked) = &result.release
                && picked.id != best_id
            {
                evidence.promote_candidate(&picked.id);
            }
            result
        }
        None => evidence.unmatched(),
    };
    Ok((evidence, result))
}

/// Note explaining why no candidate was auto-selected while weak candidates
/// remain in the release picker.
fn build_unmatched_note(candidates: &[Candidate], total_tracks: u32, searched: &[&str]) -> String {
    let best_matched = candidates.iter().map(|c| c.matched).max().unwrap_or(0);
    let by = listed(searched);
    let search_note = if searched.is_empty() {
        "the album has no title, barcode, or ISRCs to search MusicBrainz".to_string()
    } else {
        format!("MusicBrainz search by {by} returned no results")
    };
    format!(
        "AcoustID matched at most {best_matched} of {total_tracks} tracks to any single release, and {search_note}. Pick a release above if one is the right album."
    )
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
/// fetched as `identify` fetched the evidence: from `cache` (if saving) where
/// they were fetched before, unless it asked the services again.
pub fn suggest(
    evidence: &Evidence,
    cache: Option<&LookupCache>,
    release_id: &str,
    chosen: bool,
    romanize: Option<romanize::Options>,
    split: &Splitter,
    step: &(dyn Fn(Step) + Sync),
) -> Result<Identification> {
    step(Step {
        stage: Stage::Release,
        done: 0,
        total: 1,
    });
    let found = evidence.release(cache, release_id)?;
    // Picked by hand, or already the album's tagged release: kept as is.
    let keep = chosen || consensus(&evidence.tracks, "mb_release_id") == Some(release_id);
    let (release, release_saved, replaced) = if !keep && is_undesirable_status(&found.value) {
        if let Some(official) = evidence.resolve_official(cache, &found.value) {
            (official.value, official.saved, Some(found))
        } else {
            (found.value, found.saved, None)
        }
    } else {
        (found.value, found.saved, None)
    };
    let mut saved = oldest(evidence.saved, release_saved);
    let (shown, romanization) = if !romanize::needs_romanizing(&release) {
        (None, None)
    } else if let Some(options) = romanize {
        step(Step {
            stage: Stage::Romanizing,
            done: 0,
            total: 1,
        });
        let list = evidence
            .tracklist(cache, &release)
            .or_else(|| {
                replaced
                    .as_ref()
                    .filter(|p| {
                        is_pseudo(&p.value) && romanize::is_tracklist_for(&p.value, &release)
                    })
                    .cloned()
            })
            .map(|list| {
                saved = oldest(saved, list.saved);
                list.value
            });
        let (romanized, counts) = romanize::romanize(&release, list.as_deref(), options);
        let tracklist = list.map(|l| Tracklist {
            id: l.id.clone(),
            title: l.title.clone(),
            translated: romanize::is_translation(&l, &release),
        });
        let info = Romanization {
            applied: true,
            family_first: options.family_first,
            tracklist,
            titles: counts.titles,
            names: counts.names,
            left: counts.left,
        };
        (Some(romanized), Some(info))
    } else {
        let info = Romanization {
            applied: false,
            family_first: false,
            tracklist: None,
            titles: 0,
            names: 0,
            left: 0,
        };
        (None, Some(info))
    };
    let mut candidates = evidence.candidates.clone();
    if let Some(pos) = candidates.iter().position(|c| c.id == release.id) {
        if replaced.is_some() && pos > 0 {
            let picked = candidates.remove(pos);
            candidates.insert(0, picked);
        }
    } else {
        candidates.insert(0, summary_candidate(&release));
    }
    // The picked release's entry as fetched, and suggested: AcoustID's or a
    // search's title and credit can be older, or missing. Romanizing, a
    // Latin title stays when the fetched release has none.
    if let Some(c) = candidates.iter_mut().find(|c| c.id == release.id) {
        let display = shown.as_ref().unwrap_or(&release);
        let latin = !c.title.trim().is_empty() && sorts_az(&c.title);
        if !(shown.is_some() && latin && !sorts_az(&display.title)) {
            c.title = display.title.clone();
        }
        c.artist = Some(mb::credit_name(&display.artist_credit));
    }
    // Romanized, the other releases listed are too, as far as they share
    // this one's titles and names: they aren't each looked up.
    if let Some(romanized) = &shown {
        let latin = Latin::new(&release, romanized);
        for c in candidates.iter_mut().filter(|c| c.id != release.id) {
            c.title = latin.title(&c.title);
            c.artist = c.artist.as_deref().map(|a| latin.artist(a));
        }
    }
    // Suggestions come from the romanized release when there is one, its
    // titles matched against the original's too.
    let (displayed, original): (&Release, Option<&Release>) = match &shown {
        Some(romanized) => (romanized, Some(&release)),
        None => (&release, None),
    };
    let vouched = keep || evidence.method != Method::Acoustid;
    let mapped = map_tracks(&evidence.tracks, displayed, original, vouched);
    let (missing, missing_discs) = unpaired(displayed, &mapped);
    let other_artist = other_artist(&evidence.tracks, &release, &shown, &mapped, split);
    let mut notes = evidence.notes.clone();
    if let Some(p) = &replaced {
        if is_pseudo(&p.value) {
            notes.push(format!(
                "\"{}\" is a MusicBrainz pseudo-release, so a matching release was suggested instead.",
                p.value.title
            ));
        } else {
            let status = p
                .value
                .status
                .as_deref()
                .unwrap_or("non-official")
                .to_ascii_lowercase();
            notes.push(format!(
                "\"{}\" is marked {status} on MusicBrainz, so a matching release was suggested instead.",
                p.value.title
            ));
        }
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
        missing,
        missing_discs,
        notes,
        romanization,
        saved,
        other_artist,
    })
}

/// The release's artist, when more comparable paired tracks disagree with the
/// release's credits (as credited, its own name, sort name or an alias, on the
/// track or the release) than agree; None when at least half agree, or nothing
/// could be compared. `shown` is its romanized copy, if any, laid out the same.
fn other_artist(
    tracks: &[Local],
    release: &Release,
    shown: &Option<Release>,
    mapped: &[Option<(usize, usize, Via)>],
    split: &Splitter,
) -> Option<String> {
    // The names a credit gives, and whether it credits the Various Artists
    // entity, which gives none, however it's printed ("VA"): it agrees with
    // no album's names, but a compilation credited to it alone is flagged. A sort name ("Bush, Kate") is taken whole: its comma
    // doesn't part names.
    let names = |all: &[mb::Credit], out: &mut Vec<String>| -> bool {
        let credits: Vec<&mb::Credit> = all
            .iter()
            .filter(|c| c.artist.id != mb::VARIOUS_ARTISTS)
            .collect();
        let each = credits.iter().flat_map(|c| {
            std::iter::once(c.name.as_str())
                .chain(c.artist.name.as_deref())
                .chain(c.artist.aliases.iter().map(|a| a.name.as_str()))
        });
        // A joint credit as printed, unless that's partly the entity's, or
        // just its join phrases.
        let named = credits.iter().any(|c| !c.name.trim().is_empty());
        let printed = if credits.len() == all.len() && named {
            mb::credit_name(all)
        } else {
            String::new()
        };
        out.extend(credited_names(each, &printed, split));
        out.extend(credits.iter().filter_map(|c| c.artist.sort_name.clone()));
        credits.len() < all.len()
    };
    let releases: Vec<&Release> = std::iter::once(release).chain(shown.as_ref()).collect();
    // Who the release credits, for the note: its artist, else (for a
    // compilation) a paired track's.
    let mut by = mb::credit_name(&release.artist_credit);
    let mut agreed = 0usize;
    let mut disagreed = 0usize;
    for (track, hit) in tracks.iter().zip(mapped) {
        let Some((m, t, _)) = hit else { continue };
        let own = own_artists(track, split);
        let mut credited = Vec::new();
        let mut generic = false;
        for r in &releases {
            generic |= names(&r.artist_credit, &mut credited);
            if let Some(track) = r.media.get(*m).and_then(|m| m.tracks.get(*t)) {
                generic |= names(&track.artist_credit, &mut credited);
            }
        }
        credited.retain(|n| !n.trim().is_empty());
        // Nothing to compare on this track: no artist tag, or no credit.
        if own.is_empty() || credited.is_empty() && !generic {
            continue;
        }
        if credited_to(&own, &credited) {
            agreed += 1;
            continue;
        }
        if by.trim().is_empty() || various(&by) {
            let track = release.media.get(*m).and_then(|m| m.tracks.get(*t));
            let performer = track.map(|t| mb::credit_name(&t.artist_credit));
            if let Some(performer) = performer.filter(|p| !p.trim().is_empty()) {
                by = performer;
            }
        }
        if by.trim().is_empty()
            && let Some(name) = credited.first()
        {
            by = name.clone();
        }
        disagreed += 1;
    }
    (disagreed > 0 && agreed < disagreed).then(|| {
        if by.trim().is_empty() {
            "another artist".into()
        } else {
            by
        }
    })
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

/// The titles and names a release has in another script, as its romanized
/// copy writes them: for the other releases listed, which share them, whole.
/// Text read two ways (two tracks titled 明日, Ashita and Asu) is left be.
struct Latin {
    titles: HashMap<String, Option<String>>,
    /// Credits as printed, and each credited name alone, by [`credit_key`].
    credits: HashMap<String, Option<String>>,
}

impl Latin {
    fn new(release: &Release, romanized: &Release) -> Self {
        let mut latin = Latin {
            titles: HashMap::new(),
            credits: HashMap::new(),
        };
        let tracks = release
            .media
            .iter()
            .zip(&romanized.media)
            .flat_map(|(m, n)| m.tracks.iter().zip(&n.tracks));
        let pairs = std::iter::once((
            (&release.title, &release.artist_credit),
            (&romanized.title, &romanized.artist_credit),
        ))
        .chain(tracks.map(|(t, u)| ((&t.title, &t.artist_credit), (&u.title, &u.artist_credit))));
        for ((title, credit), (latin_title, latin_credit)) in pairs {
            Self::add(&mut latin.titles, title, title.clone(), latin_title);
            let printed = mb::credit_name(credit);
            let key = credit_key(&printed);
            Self::add(
                &mut latin.credits,
                &printed,
                key,
                &mb::credit_name(latin_credit),
            );
            for (c, d) in credit.iter().zip(latin_credit) {
                Self::add(&mut latin.credits, &c.name, credit_key(&c.name), &d.name);
            }
        }
        latin
    }

    /// `from` reads as `to`, filed under `key`.
    fn add(map: &mut HashMap<String, Option<String>>, from: &str, key: String, to: &str) {
        if from.trim().is_empty() || from == to || sorts_az(from) {
            return;
        }
        map.entry(key)
            .and_modify(|v| {
                if v.as_deref() != Some(to) {
                    *v = None;
                }
            })
            .or_insert_with(|| Some(to.to_string()));
    }

    fn title(&self, title: &str) -> String {
        self.titles
            .get(title)
            .cloned()
            .flatten()
            .unwrap_or_else(|| title.to_string())
    }

    fn artist(&self, credit: &str) -> String {
        self.credits
            .get(&credit_key(credit))
            .cloned()
            .flatten()
            .unwrap_or_else(|| credit.to_string())
    }
}

/// A credit as compared: without spaces, but between Latin letters or digits,
/// fullwidth ones too ("A B" isn't "AB"), as AcoustID prints some credits
/// without them ("鈴木雅之feat.伊原六花").
fn credit_key(credit: &str) -> String {
    let latin = |c: char| {
        c.is_alphabetic() && romanize::latin(c) || c.is_ascii_digit() || ('０'..='９').contains(&c)
    };
    // An accent may follow its letter as a mark of its own.
    let accent = |c: char| ('\u{300}'..='\u{36f}').contains(&c);
    let mut out = String::new();
    for word in credit.split_whitespace() {
        if out.trim_end_matches(accent).ends_with(latin) && word.starts_with(latin) {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

fn summary_candidate(r: &Release) -> Candidate {
    let s = summary(r);
    Candidate {
        id: s.id,
        title: s.title,
        artist: Some(s.artist),
        date: s.date,
        country: s.country,
        format: s.format,
        track_count: Some(s.track_count),
        matched: 0,
    }
}

/// Pair each local track with a release track: by fingerprint, then by
/// ISRC, then by disc and track number (when the release has as many tracks
/// as the album and the fingerprint/ISRC pairs back the numbering up), then
/// by title. Returns (medium, track, how).
fn map_tracks(
    tracks: &[Local],
    release: &Release,
    original: Option<&Release>,
    vouched: bool,
) -> Vec<Option<(usize, usize, Via)>> {
    let positions: Vec<(usize, usize, u32, u32)> = release
        .media
        .iter()
        .enumerate()
        .flat_map(|(m, medium)| {
            let disc = medium.position.unwrap_or(m as u32 + 1);
            medium
                .tracks
                .iter()
                .enumerate()
                .map(move |(t, track)| (m, t, disc, track.position.unwrap_or(t as u32 + 1)))
        })
        .collect();
    let track_at = |m: usize, t: usize| &release.media[m].tracks[t];
    let single = release.media.len() == 1;
    let mut taken: HashSet<(usize, usize)> = HashSet::new();
    let mut out = vec![None; tracks.len()];

    let local_title_keys: Vec<String> = tracks
        .iter()
        .map(|l| {
            l.values
                .get("title")
                .map(String::as_str)
                .map(title_key)
                .unwrap_or_default()
        })
        .collect();
    let slot_title_keys = |r: &Release| -> Vec<String> {
        positions
            .iter()
            .map(|(m, t, _, _)| title_key(&r.media[*m].tracks[*t].title))
            .collect()
    };
    let rel_title_keys = slot_title_keys(release);
    let orig_title_keys = original.map(slot_title_keys);
    let title_matches = |i: usize, p: usize| -> bool {
        let lt = &local_title_keys[i];
        !lt.is_empty()
            && (rel_title_keys[p] == *lt || orig_title_keys.as_ref().is_some_and(|o| o[p] == *lt))
    };
    // How badly a track's tags fit a position; the lowest is the best fit.
    let misfit = |i: usize, p: usize| {
        let local = &tracks[i];
        let (_, _, disc, pos) = positions[p];
        let same_track = local.track == Some(pos);
        let same_place = same_track && (local.disc.unwrap_or(1) == disc || single);
        (!title_matches(i, p), !same_place, !same_track)
    };

    // Priority-ordered AcoustID assignment: prefer exact title matches, exact
    // disc+track position, matching track number (for bonus discs without a
    // disc_number tag), unambiguous tracks over multi-hit collisions, and
    // higher AcoustID scores. This prevents a track with a colliding recording
    // earlier in the album from stealing another track's true slot.
    let mut acoustid_edges: Vec<(usize, usize, f64)> = Vec::new();
    let mut acoustid_choices = vec![0usize; tracks.len()];
    let mut acoustid_best = vec![0f64; tracks.len()];
    for (i, local) in tracks.iter().enumerate() {
        let mut by_rec: HashMap<&str, f64> = HashMap::new();
        for (rec_id, _, score) in &local.recordings {
            let entry = by_rec.entry(rec_id.as_str()).or_insert(*score);
            *entry = entry.max(*score);
        }
        for (p, &(m, t, _, _)) in positions.iter().enumerate() {
            if let Some(&score) = track_at(m, t)
                .recording
                .as_ref()
                .and_then(|r| by_rec.get(r.id.as_str()))
            {
                acoustid_edges.push((i, p, score));
                acoustid_choices[i] += 1;
                acoustid_best[i] = acoustid_best[i].max(score);
            }
        }
    }
    // A track with several hits compares each hit against its best hit on this
    // release, so two similar tracks hitting the same slots stay in album order
    // rather than swapping on a slight raw-score difference.
    let fit = |i: usize, score: f64| {
        if acoustid_choices[i] > 1 {
            score - acoustid_best[i]
        } else {
            score
        }
    };
    acoustid_edges.sort_by(|&(i1, p1, s1), &(i2, p2, s2)| {
        let key = |i: usize, p: usize| (misfit(i, p), acoustid_choices[i] > 1);
        key(i1, p1)
            .cmp(&key(i2, p2))
            .then_with(|| fit(i2, s2).total_cmp(&fit(i1, s1)))
            .then_with(|| (i1, p1).cmp(&(i2, p2)))
    });
    for (i, p, _) in acoustid_edges {
        let (m, t, _, _) = positions[p];
        if out[i].is_none() && taken.insert((m, t)) {
            out[i] = Some((m, t, Via::Acoustid));
        }
    }

    let mut isrc_edges: Vec<(usize, usize)> = Vec::new();
    let mut isrc_choices = vec![0usize; tracks.len()];
    for (i, local) in tracks.iter().enumerate() {
        let Some(code) = local
            .values
            .get("isrc")
            .filter(|_| out[i].is_none())
            .and_then(|v| as_isrc(v))
        else {
            continue;
        };
        for (p, &(m, t, _, _)) in positions.iter().enumerate() {
            if !taken.contains(&(m, t))
                && track_at(m, t)
                    .recording
                    .as_ref()
                    .is_some_and(|r| r.isrcs.iter().any(|c| c.eq_ignore_ascii_case(&code)))
            {
                isrc_edges.push((i, p));
                isrc_choices[i] += 1;
            }
        }
    }
    isrc_edges.sort_by_key(|&(i, p)| (misfit(i, p), isrc_choices[i] > 1, i, p));
    for (i, p) in isrc_edges {
        let (m, t, _, _) = positions[p];
        if out[i].is_none() && taken.insert((m, t)) {
            out[i] = Some((m, t, Via::Isrc));
        }
    }
    // Numbers only mean the same thing when the release is laid out like the
    // album, positioned audio/ISRC hits mostly agree with track numbering, and
    // a lone unvouched audio/ISRC hit on a 3+ track album has corroboration;
    // otherwise track 3 is some other song.
    let verified = out.iter().filter(|m| m.is_some()).count();
    let mut aligned_hits = 0usize;
    let mut misaligned_hits = 0usize;
    for (local, hit) in tracks.iter().zip(&out) {
        let Some((m, t, _)) = hit else { continue };
        let disc = release.media[*m].position.unwrap_or(*m as u32 + 1);
        let pos = release.media[*m].tracks[*t]
            .position
            .unwrap_or(*t as u32 + 1);
        if local.track.is_none() && (single || local.disc.is_none()) {
            continue;
        }
        let ok = local.track.is_none_or(|n| n == pos)
            && (single || local.disc.is_none_or(|d| d == disc));
        if ok {
            aligned_hits += 1;
        } else {
            misaligned_hits += 1;
        }
    }
    let aligned = misaligned_hits == 0 || aligned_hits > misaligned_hits;
    let corroborated = vouched
        || verified == 0
        || verified >= 2
        || verified * 2 >= tracks.len()
        || consensus(tracks, "mb_release_id") == Some(release.id.as_str())
        || album_title_matches(tracks, release, original)
        || has_title_match(tracks, &out, &taken, &positions, release, original);
    let same_shape = positions.len() == tracks.len()
        && release
            .media
            .iter()
            .all(|m| m.size() as usize == m.tracks.len())
        && aligned
        && corroborated;
    for (i, local) in tracks.iter().enumerate() {
        let Some(pos) = local.track.filter(|_| same_shape && out[i].is_none()) else {
            continue;
        };
        if local.disc.is_none() && !single {
            continue;
        }
        let disc = local.disc.unwrap_or(1);
        if let Some(&(m, t, _, _)) = positions
            .iter()
            .find(|(m, t, d, p)| !taken.contains(&(*m, *t)) && *p == pos && (*d == disc || single))
        {
            taken.insert((m, t));
            out[i] = Some((m, t, Via::Position));
        }
    }
    let titled = tracks
        .iter()
        .zip(&out)
        .any(|(local, mapped)| mapped.is_none() && local.values.contains_key("title"));
    // Each of `taken` is a distinct position: all taken when as many.
    if !titled || taken.len() == positions.len() {
        return out;
    }
    // Only the positions still free, in release order (which breaks ties).
    let positions: Vec<(usize, usize, u32, u32)> = positions
        .into_iter()
        .filter(|(m, t, _, _)| !taken.contains(&(*m, *t)))
        .collect();
    // Their titles as compared, each folded once; romanized or not, the
    // album's title may be either.
    let keys = |r: &Release| -> Vec<String> {
        positions
            .iter()
            .map(|(m, t, _, _)| fold(&r.media[*m].tracks[*t].title).to_lowercase())
            .collect()
    };
    let titles = keys(release);
    let originals = original.map(keys);
    for (i, local) in tracks.iter().enumerate() {
        let Some(title) = local.values.get("title").filter(|_| out[i].is_none()) else {
            continue;
        };
        let title = fold(title).to_lowercase();
        // A title on the release twice ("Intro" on each disc): the one at the
        // track's own disc and number, if it says; else the first.
        let elsewhere = |disc: u32, pos: u32| {
            (
                !single && local.disc.is_some_and(|d| d != disc),
                local.track.is_some_and(|n| n != pos),
            )
        };
        let mut hit: Option<((bool, bool), usize)> = None;
        for (j, &(m, t, disc, pos)) in positions.iter().enumerate() {
            let rank = elsewhere(disc, pos);
            if taken.contains(&(m, t)) || hit.is_some_and(|(best, _)| best <= rank) {
                continue;
            }
            if titles[j] == title || originals.as_ref().is_some_and(|o| o[j] == title) {
                hit = Some((rank, j));
                if rank == (false, false) {
                    break;
                }
            }
        }
        if let Some((_, j)) = hit {
            let (m, t, _, _) = positions[j];
            taken.insert((m, t));
            out[i] = Some((m, t, Via::Title));
        }
    }
    out
}

fn album_title_matches(tracks: &[Local], release: &Release, original: Option<&Release>) -> bool {
    let Some(album) = consensus(tracks, "album")
        .map(title_key)
        .filter(|t| !t.is_empty())
    else {
        return false;
    };
    title_key(&release.title) == album || original.is_some_and(|o| title_key(&o.title) == album)
}

fn has_title_match(
    tracks: &[Local],
    out: &[Option<(usize, usize, Via)>],
    taken: &HashSet<(usize, usize)>,
    positions: &[(usize, usize, u32, u32)],
    release: &Release,
    original: Option<&Release>,
) -> bool {
    let mut free_titles: HashSet<String> = HashSet::new();
    for &(m, t, _, _) in positions {
        if taken.contains(&(m, t)) {
            continue;
        }
        let k = fold(&release.media[m].tracks[t].title).to_lowercase();
        if !k.is_empty() {
            free_titles.insert(k);
        }
        if let Some(orig) = original {
            let ok = fold(&orig.media[m].tracks[t].title).to_lowercase();
            if !ok.is_empty() {
                free_titles.insert(ok);
            }
        }
    }
    tracks.iter().zip(out).any(|(local, hit)| {
        hit.is_none()
            && local
                .values
                .get("title")
                .map(|t| fold(t).to_lowercase())
                .is_some_and(|k| !k.is_empty() && free_titles.contains(&k))
    })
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
/// pairs them), and its discs with none paired, apart. Nothing when no track
/// was paired: then the release's tracklist says nothing about the album's.
fn unpaired(
    release: &Release,
    mapped: &[Option<(usize, usize, Via)>],
) -> (Vec<ReleaseTrack>, Vec<ReleaseDisc>) {
    let taken: HashSet<(usize, usize)> = mapped.iter().flatten().map(|&(m, t, _)| (m, t)).collect();
    let mut missing = Vec::new();
    let mut discs = Vec::new();
    if taken.is_empty() {
        return (missing, discs);
    }
    let multi_disc = release.media.len() > 1;
    for (m, medium) in release.media.iter().enumerate() {
        let disc = medium.position.unwrap_or(m as u32 + 1);
        let none_paired = (0..medium.tracks.len()).all(|t| !taken.contains(&(m, t)));
        if multi_disc && none_paired && medium.size() > 0 {
            discs.push(ReleaseDisc {
                position: disc,
                format: medium.format.clone(),
                title: medium.title.clone().filter(|t| !t.is_empty()),
                tracks: medium.size(),
            });
            continue;
        }
        for (t, track) in medium.tracks.iter().enumerate() {
            if !taken.contains(&(m, t)) {
                missing.push(ReleaseTrack {
                    position: position(multi_disc, disc, track.position.unwrap_or(t as u32 + 1)),
                    title: track.title.clone(),
                    length_ms: track.length,
                });
            }
        }
    }
    (missing, discs)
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

fn push(out: &mut Vec<(&'static str, String)>, kind: &'static str, value: Option<String>) {
    if let Some(v) = value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
    {
        out.push((kind, v));
    }
}

/// Values every track of the release shares; several of one kind are
/// joined by `separator`.
fn release_values(r: &Release, separator: &str) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    let rg = r.release_group.as_ref();
    push(&mut out, "album", Some(r.title.clone()));
    push(
        &mut out,
        "album_artist",
        Some(mb::credit_name(&r.artist_credit)),
    );
    push(
        &mut out,
        "album_artists",
        joined(r.artist_credit.iter().map(|c| c.name.clone()), separator),
    );
    push(
        &mut out,
        "album_artist_sort",
        Some(mb::credit_sort(&r.artist_credit)),
    );
    push(&mut out, "date", r.date.clone());
    push(
        &mut out,
        "original_date",
        rg.and_then(|g| g.first_release_date.clone()),
    );
    let genres = if r.genres.is_empty() {
        rg.map(|g| g.genres.as_slice()).unwrap_or_default()
    } else {
        &r.genres
    };
    // The most voted first; ties keep MusicBrainz's order.
    let mut genres: Vec<_> = genres.iter().collect();
    genres.sort_by_key(|g| std::cmp::Reverse(g.count));
    push(
        &mut out,
        "genre",
        joined(genres.iter().map(|g| genre_case(&g.name)), separator),
    );
    let label = r.label_info.iter().find(|l| {
        l.label.as_ref().is_some_and(|l| l.name != "[no label]") || l.catalog_number.is_some()
    });
    push(
        &mut out,
        "label",
        label
            .and_then(|l| l.label.as_ref())
            .map(|l| l.name.clone())
            .filter(|n| n != "[no label]"),
    );
    push(
        &mut out,
        "catalog_number",
        label
            .and_then(|l| l.catalog_number.clone())
            .filter(|c| !c.eq_ignore_ascii_case("[none]")),
    );
    push(&mut out, "barcode", r.barcode.clone());
    push(&mut out, "release_country", r.country.clone());
    push(
        &mut out,
        "release_type",
        rg.and_then(|g| {
            let primary = g.primary_type.as_ref()?.to_lowercase();
            let rest = g.secondary_types.iter().map(|t| t.to_lowercase());
            joined(std::iter::once(primary).chain(rest), separator)
        }),
    );
    push(
        &mut out,
        "disc_total",
        (!r.media.is_empty()).then(|| r.media.len().to_string()),
    );
    push(&mut out, "mb_release_id", Some(r.id.clone()));
    push(&mut out, "mb_release_group_id", rg.map(|g| g.id.clone()));
    push(
        &mut out,
        "mb_release_artist_id",
        joined(
            r.artist_credit.iter().map(|c| c.artist.id.clone()),
            separator,
        ),
    );
    let first = r.artist_credit.first().map(|c| &c.artist.id);
    push(
        &mut out,
        "compilation",
        first
            .filter(|id| *id == mb::VARIOUS_ARTISTS)
            .map(|_| "1".to_string()),
    );
    push(
        &mut out,
        "script",
        r.text.as_ref().and_then(|t| t.script.clone()),
    );
    push(
        &mut out,
        "language",
        r.text.as_ref().and_then(|t| t.language.clone()),
    );
    out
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
    let mut out = Vec::new();
    let credit = if track.artist_credit.is_empty() {
        &r.artist_credit
    } else {
        &track.artist_credit
    };
    // "[unknown]" is MusicBrainz's placeholder for a title it doesn't know:
    // the file's own stays. ("[untitled]" is a track released without one.)
    let known = !track.title.trim().eq_ignore_ascii_case("[unknown]");
    push(&mut out, "title", known.then(|| track.title.clone()));
    push(&mut out, "artist", Some(mb::credit_name(credit)));
    push(
        &mut out,
        "artists",
        joined(credit.iter().map(|c| c.name.clone()), separator),
    );
    push(&mut out, "artist_sort", Some(mb::credit_sort(credit)));
    push(
        &mut out,
        "track_number",
        track.position.map(|p| p.to_string()),
    );
    push(
        &mut out,
        "track_total",
        Some(
            medium
                .track_count
                .unwrap_or(medium.tracks.len() as u32)
                .to_string(),
        ),
    );
    push(
        &mut out,
        "disc_number",
        medium.position.map(|p| p.to_string()),
    );
    push(&mut out, "media", medium.format.clone());
    push(&mut out, "disc_subtitle", medium.title.clone());
    push(&mut out, "mb_track_id", Some(track.id.clone()));
    let recording = track.recording.as_ref();
    push(&mut out, "mb_recording_id", recording.map(|r| r.id.clone()));
    push(
        &mut out,
        "mb_artist_id",
        joined(credit.iter().map(|c| c.artist.id.clone()), separator),
    );
    push(
        &mut out,
        "isrc",
        recording.and_then(|r| r.isrcs.first().cloned()),
    );
    push(&mut out, "acoustid", acoustid.map(str::to_string));
    out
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
    let mapped = map_tracks(tracks, release, original, false);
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
                    tags::can_store(local.tag_type, kind)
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

    /// Searches answered from saved lookups; one that isn't saved fails.
    fn searching(cache: &LookupCache) -> mb::Client<'_> {
        mb::Client {
            cache: Some(cache),
            fresh: false,
        }
    }

    fn found(id: &str, title: &str, score: u32, tracks: u32, date: &str) -> serde_json::Value {
        serde_json::json!({"id": id, "title": title, "score": score, "track-count": tracks,
            "date": date, "artist-credit": [{"name": "汐れいら",
                "artist": {"id": "c9c4b066-7ac7-455a-aff5-b4684f769876", "sort-name": "Ushio Reira"}}]})
    }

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
        assert_eq!(listed(&["barcode"]), "barcode");
        assert_eq!(
            listed(&["barcode", "ISRC", "title and artist"]),
            "barcode, ISRC, and title and artist"
        );
    }

    #[test]
    fn a_barcode_settles_it_without_searching_by_title() {
        let cache = LookupCache::in_memory();
        let body = serde_json::json!({"releases": [
            found("a1111111-1111-4111-8111-111111111111", "Clover (CD)", 100, 3, "2026-09-02"),
            found("b2222222-2222-4222-8222-222222222222", "Clover", 100, 2, "2026-08-29"),
        ]});
        // A 12-digit UPC is asked for as the EAN too.
        mb::save_search(
            &cache,
            "release",
            "barcode:(454736682783 OR 0454736682783)",
            &body.to_string(),
        );
        let tracks = [
            local(1, &[("album", "Clover"), ("artist", "Ushio Reira")]),
            local(2, &[("album", "Clover"), ("artist", "Ushio Reira")]),
        ];
        let split = Splitter::default();
        // Searching by title would fail: nothing is saved for it.
        let s = tag_candidates(searching(&cache), &tracks, Some("454736682783"), &split).unwrap();
        assert_eq!(s.value.method, Method::Barcode);
        assert_eq!(s.value.by, ["barcode"]);
        let titles: Vec<&str> = s
            .value
            .found
            .iter()
            .map(|(_, c)| c.title.as_str())
            .collect();
        // The one with the album's two tracks first.
        assert_eq!(titles, ["Clover", "Clover (CD)"]);
        assert!(s.saved.is_some());

        // Only on a release with more tracks: the product the files came
        // from, with tracks missing here. It settles it all the same.
        let cd = serde_json::json!({"releases": [
            found("a1111111-1111-4111-8111-111111111111", "Clover (CD)", 100, 3, "2026-09-02"),
        ]});
        mb::save_search(
            &cache,
            "release",
            "barcode:(454736682784 OR 0454736682784)",
            &cd.to_string(),
        );
        let s = tag_candidates(searching(&cache), &tracks, Some("454736682784"), &split).unwrap();
        assert_eq!(s.value.method, Method::Barcode);
        // Shared with an edition with fewer tracks, listed first: that one
        // goes after.
        let both = serde_json::json!({"releases": [
            found("c3333333-3333-4333-8333-333333333333", "Clover (Single)", 100, 1, "2026-07-11"),
            found("a1111111-1111-4111-8111-111111111111", "Clover (CD)", 100, 3, "2026-09-02"),
        ]});
        mb::save_search(
            &cache,
            "release",
            "barcode:(454736682785 OR 0454736682785)",
            &both.to_string(),
        );
        let s = tag_candidates(searching(&cache), &tracks, Some("454736682785"), &split).unwrap();
        assert_eq!(s.value.method, Method::Barcode);
        let titles: Vec<&str> = s
            .value
            .found
            .iter()
            .map(|(_, c)| c.title.as_str())
            .collect();
        assert_eq!(titles, ["Clover (CD)", "Clover (Single)"]);

        // A 13-digit EAN with a leading 0 is asked for as the UPC too. Found
        // only on a release with fewer tracks, perhaps another edition with
        // the same barcode, it doesn't settle it: the title search's release
        // laid out like the album comes first.
        let single = serde_json::json!({"releases": [
            found("c3333333-3333-4333-8333-333333333333", "Clover (Single)", 100, 1, "2026-07-11"),
        ]});
        mb::save_search(
            &cache,
            "release",
            "barcode:(0454736682783 OR 454736682783)",
            &single.to_string(),
        );
        let title = r#"release:"Clover" AND (artist:"Ushio Reira" OR artistname:"Ushio Reira")"#;
        let titled = serde_json::json!({"releases": [
            found("b2222222-2222-4222-8222-222222222222", "Clover", 100, 2, "2026-08-29"),
        ]});
        mb::save_search(&cache, "release", title, &titled.to_string());
        let s = tag_candidates(searching(&cache), &tracks, Some("0454736682783"), &split).unwrap();
        assert_eq!(s.value.method, Method::Tags);
        assert_eq!(s.value.by, ["barcode", "title and artist"]);
        let titles: Vec<&str> = s
            .value
            .found
            .iter()
            .map(|(_, c)| c.title.as_str())
            .collect();
        assert_eq!(titles, ["Clover", "Clover (Single)"]);

        // Not laid out like the album either: the barcode's comes first.
        let other = serde_json::json!({"releases": [
            found("d4444444-4444-4444-8444-444444444444", "Clover", 100, 5, "2026-08-29"),
        ]});
        mb::save_search(&cache, "release", title, &other.to_string());
        let s = tag_candidates(searching(&cache), &tracks, Some("0454736682783"), &split).unwrap();
        assert_eq!(s.value.method, Method::Barcode);
        let titles: Vec<&str> = s
            .value
            .found
            .iter()
            .map(|(_, c)| c.title.as_str())
            .collect();
        assert_eq!(titles, ["Clover (Single)", "Clover"]);
    }

    #[test]
    fn isrcs_find_the_release_holding_most_of_the_tracks() {
        let cache = LookupCache::in_memory();
        let deluxe = found(
            "a1111111-1111-4111-8111-111111111111",
            "Messiah (Deluxe)",
            100,
            5,
            "2026-01-07",
        );
        let compilation = found(
            "b2222222-2222-4222-8222-222222222222",
            "Best",
            100,
            4,
            "2027-01-01",
        );
        let original = found(
            "c3333333-3333-4333-8333-333333333333",
            "メシア",
            100,
            4,
            "2026-01-07",
        );
        let english = found(
            "d4444444-4444-4444-8444-444444444444",
            "Messiah",
            100,
            4,
            "2027-06-01",
        );
        let all = serde_json::json!([deluxe, compilation, original, english]);
        let body = serde_json::json!({"recordings": [
            {"id": "r1", "isrcs": ["JPB602601761"], "releases": all},
            {"id": "r2", "isrcs": ["JPB602601762"], "releases": all},
            {"id": "r3", "isrcs": ["JPB602601763", "USXX00000001"], "releases": all},
            {"id": "r4", "isrcs": ["JPB602601764"], "releases": [deluxe, original, english]},
        ]});
        mb::save_search(
            &cache,
            "recording",
            "isrc:(JPB602601761 OR JPB602601762 OR JPB602601763 OR JPB602601764)",
            &body.to_string(),
        );
        let tracks: Vec<Local> = (1..=4)
            .map(|i| {
                local(
                    i,
                    &[
                        ("album", "Messiah"),
                        ("isrc", &format!("jp-b60-26-0176{i}")),
                    ],
                )
            })
            .collect();
        let s = tag_candidates(searching(&cache), &tracks, None, &Splitter::default()).unwrap();
        assert_eq!(s.value.method, Method::Isrc);
        let found: Vec<(u32, &str)> = s
            .value
            .found
            .iter()
            .map(|(share, c)| (*share, c.title.as_str()))
            .collect();
        // Every recording first, even on a release with a fifth track, and
        // ahead of a compilation of the album's length holding three. Of
        // equal ones, the album's title comes before the earlier release.
        assert_eq!(
            found,
            [
                (100, "Messiah"),
                (100, "メシア"),
                (100, "Messiah (Deluxe)"),
                (75, "Best")
            ]
        );
    }

    #[test]
    fn a_few_isrcs_and_failed_searches_leave_the_title_search_to_decide() {
        let cache = LookupCache::in_memory();
        let tracks: Vec<Local> = (1..=3)
            .map(|i| {
                let isrc = format!("JPB60260177{i}");
                local(
                    i,
                    &[
                        ("album", "Soramimi"),
                        ("album_artist", "Nanatsukaze"),
                        ("isrc", &isrc),
                    ],
                )
            })
            .collect();
        // One of the three, on a compilation.
        let best = found(
            "b2222222-2222-4222-8222-222222222222",
            "Best",
            100,
            20,
            "2027-01-01",
        );
        let body = serde_json::json!({"recordings": [{"id": "r1", "isrcs": ["JPB602601771"], "releases": [best]}]});
        mb::save_search(
            &cache,
            "recording",
            "isrc:(JPB602601771 OR JPB602601772 OR JPB602601773)",
            &body.to_string(),
        );
        let search = |cache: &LookupCache| {
            let s = tag_candidates(
                searching(cache),
                &tracks,
                Some("4571694792695"),
                &Splitter::default(),
            )
            .unwrap();
            let titles: Vec<(u32, String)> = s
                .value
                .found
                .iter()
                .map(|(score, c)| (*score, c.title.clone()))
                .collect();
            (s.value.method, titles, s.value.by)
        };
        // Nothing is saved for the barcode or the title search, so asking
        // fails: with the compilation found, that only finds nothing.
        let (method, titles, by) = search(&cache);
        assert_eq!(by, ["barcode", "ISRC", "title and artist"]);
        assert_eq!(
            (method, titles),
            (Method::Isrc, vec![(33, "Best".to_string())])
        );

        // Nothing good by title, and the artist search fails too.
        let title = r#"release:"Soramimi" AND (artist:"Nanatsukaze" OR artistname:"Nanatsukaze")"#;
        let poor = serde_json::json!({"releases": [found("e5555555-5555-4555-8555-555555555555", "Sora", 40, 1, "")]});
        mb::save_search(&cache, "release", title, &poor.to_string());
        assert_eq!(search(&cache).0, Method::Isrc);

        // Found by title with a fourth track, which isn't here: still ahead
        // of the compilation holding one of the three.
        let ep = serde_json::json!({"releases": [found("f6666666-6666-4666-8666-666666666666", "Soramimi", 100, 4, "2026-02-01")]});
        mb::save_search(&cache, "release", title, &ep.to_string());
        let (method, titles, _) = search(&cache);
        assert_eq!(method, Method::Tags);
        assert_eq!(
            titles,
            [(100, "Soramimi".to_string()), (33, "Best".to_string())]
        );
    }

    #[test]
    fn an_artist_credited_by_another_name_is_looked_up() {
        let cache = LookupCache::in_memory();
        let tracks = [local(
            1,
            &[("album", "Clover"), ("album_artist", "Ushio Reira")],
        )];
        // The release credits 汐れいら, so searching by "Ushio Reira" finds
        // nothing good.
        let poor = serde_json::json!({"releases": [found("e5555555-5555-4555-8555-555555555555", "Clover Field", 40, 1, "")]});
        mb::save_search(
            &cache,
            "release",
            r#"release:"Clover" AND (artist:"Ushio Reira" OR artistname:"Ushio Reira")"#,
            &poor.to_string(),
        );
        let artists = serde_json::json!({"artists": [
            {"id": "c9c4b066-7ac7-455a-aff5-b4684f769876", "name": "汐れいら", "score": 100,
             "sort-name": "Ushio Reira", "aliases": [{"name": "Reira Ushio"}]},
            {"id": "a2b6c01e-6b23-4a55-ba3f-52851b1d2664", "name": "汐れいら", "score": 96, "sort-name": "Ushio, Reira"},
            {"id": "0b1c1b0e-7a1e-4c2f-9c2e-6b7f5e0c1d2a", "name": "Ushio Reira Band", "score": 90, "sort-name": "Ushio Reira Band"},
            {"id": "e807d2cf-0b93-4ba1-ba89-f62347719dfd", "name": "REIRA", "score": 49, "sort-name": "REIRA"},
        ]});
        mb::save_search(
            &cache,
            "artist",
            r#"artist:"Ushio Reira" OR sortname:"Ushio Reira" OR alias:"Ushio Reira""#,
            &artists.to_string(),
        );
        let clover = serde_json::json!({"releases": [found("f6666666-6666-4666-8666-666666666666", "Clover", 100, 1, "2026-09-02")]});
        mb::save_search(
            &cache,
            "release",
            r#"release:"Clover" AND arid:("c9c4b066-7ac7-455a-aff5-b4684f769876" OR "a2b6c01e-6b23-4a55-ba3f-52851b1d2664")"#,
            &clover.to_string(),
        );
        let split = Splitter::default();
        let s = tag_candidates(searching(&cache), &tracks, None, &split).unwrap();
        assert_eq!(s.value.method, Method::Tags);
        assert_eq!(s.value.by, ["title and artist"]);
        let ids: Vec<&str> = s.value.found.iter().map(|(_, c)| c.id.as_str()).collect();
        assert_eq!(ids, ["f6666666-6666-4666-8666-666666666666"]);

        // Tagged with the artist's own name: the first search matched them by
        // it (`artistname`) whatever the release credits, so a search by
        // their id would find nothing more and isn't made.
        let tracks = [local(
            1,
            &[("album", "Clover"), ("album_artist", "汐れいら")],
        )];
        mb::save_search(
            &cache,
            "release",
            r#"release:"Clover" AND (artist:"汐れいら" OR artistname:"汐れいら")"#,
            &poor.to_string(),
        );
        mb::save_search(
            &cache,
            "artist",
            r#"artist:"汐れいら" OR sortname:"汐れいら" OR alias:"汐れいら""#,
            &serde_json::json!({"artists": [{"id": "c9c4b066-7ac7-455a-aff5-b4684f769876", "name": "汐れいら", "sort-name": "Ushio Reira"}]}).to_string(),
        );
        mb::save_search(
            &cache,
            "release",
            r#"release:"Clover" AND arid:("c9c4b066-7ac7-455a-aff5-b4684f769876")"#,
            &clover.to_string(),
        );
        let s = tag_candidates(searching(&cache), &tracks, None, &split).unwrap();
        assert!(s.value.found.is_empty());
    }

    // Bugs caught: 0, False positives: 1
    #[test]
    fn split_artist_and_relaxed_title_search_finds_character_song_singles() {
        let cache = LookupCache::in_memory();
        let split = Splitter::new("; ", &["(CV:".into()]);
        let album = "Sora no Woto Character Image Song Single - Negaigoto Kimi to";
        let poor = serde_json::json!({"releases": [found("e5555555-5555-4555-8555-555555555555", "Other", 40, 1, "")]});
        let credit = "Kanata; Kanemoto Hisako";
        let tracks: Vec<Local> = (1..=3)
            .map(|i| local(i, &[("album", album), ("album_artist", credit)]))
            .collect();

        // Exact phrase search with the compound credit returns nothing.
        mb::save_search(
            &cache,
            "release",
            r#"release:"Sora no Woto Character Image Song Single \- Negaigoto Kimi to" AND (artist:"Kanata; Kanemoto Hisako" OR artistname:"Kanata; Kanemoto Hisako")"#,
            &poor.to_string(),
        );
        // Each part is looked up on its own: "Kanata" matches three artists,
        // and "Kanemoto Hisako" resolves 金元寿子 via sort name.
        mb::save_search(
            &cache,
            "artist",
            r#"artist:"Kanata" OR sortname:"Kanata" OR alias:"Kanata""#,
            &serde_json::json!({"artists": [
                {"id": "11111111-1111-4111-8111-111111111111", "name": "Kanata"},
                {"id": "22222222-2222-4222-8222-222222222222", "name": "Kanata"},
                {"id": "33333333-3333-4333-8333-333333333333", "name": "Kanata"},
            ]})
            .to_string(),
        );
        mb::save_search(
            &cache,
            "artist",
            r#"artist:"Kanemoto Hisako" OR sortname:"Kanemoto Hisako" OR alias:"Kanemoto Hisako""#,
            &serde_json::json!({"artists": [
                {"id": "542b9bd8-fd5b-4d40-b9dc-f7b37650086a", "name": "金元寿子", "sort-name": "Kanemoto, Hisako"},
            ]})
            .to_string(),
        );
        // Exact phrase search by arid still misses because of the extra word "Single".
        mb::save_search(
            &cache,
            "release",
            r#"release:"Sora no Woto Character Image Song Single \- Negaigoto Kimi to" AND arid:("11111111-1111-4111-8111-111111111111" OR "22222222-2222-4222-8222-222222222222" OR "33333333-3333-4333-8333-333333333333" OR "542b9bd8-fd5b-4d40-b9dc-f7b37650086a")"#,
            &poor.to_string(),
        );
        // Tokenized term search returns both "Negaigoto Kimi to" (100) and
        // unrelated "Adoration" (80); title-word subset filtering keeps only
        // "Negaigoto Kimi to" and caps its score at 99.
        let hit = serde_json::json!({"releases": [
            found("1197e477-d345-4fe6-be16-1f11c2822f0c", "Sora no Woto Character Image Song \"Negaigoto Kimi to\"", 100, 3, "2010-03-24"),
            found("8eaefe48-c0ea-43e2-b12f-c772f010e06a", "Sora no Woto Character Image Song \"Adoration\"", 80, 3, "2010-03-24"),
        ]});
        mb::save_search(
            &cache,
            "release",
            r#"release:("Sora" "no" "Woto" "Character" "Image" "Song" "Single" "Negaigoto" "Kimi" "to") AND arid:("11111111-1111-4111-8111-111111111111" OR "22222222-2222-4222-8222-222222222222" OR "33333333-3333-4333-8333-333333333333" OR "542b9bd8-fd5b-4d40-b9dc-f7b37650086a")"#,
            &hit.to_string(),
        );

        let s = tag_candidates(searching(&cache), &tracks, None, &split).unwrap();
        assert_eq!(s.value.method, Method::Tags);
        let scored: Vec<(u32, &str)> = s
            .value
            .found
            .iter()
            .map(|(score, c)| (*score, c.id.as_str()))
            .collect();
        // "Adoration" shares most words, but it's another single.
        assert_eq!(scored, [(99, "1197e477-d345-4fe6-be16-1f11c2822f0c")]);

        // Single artist already matching MusicBrainz's canonical name still gets
        // the relaxed term fallback for a multi-word title (without re-running
        // an exact phrase search by arid).
        let single_tracks = [local(1, &[("album", album), ("album_artist", "金元寿子")])];
        mb::save_search(
            &cache,
            "release",
            r#"release:"Sora no Woto Character Image Song Single \- Negaigoto Kimi to" AND (artist:"金元寿子" OR artistname:"金元寿子")"#,
            &poor.to_string(),
        );
        mb::save_search(
            &cache,
            "artist",
            r#"artist:"金元寿子" OR sortname:"金元寿子" OR alias:"金元寿子""#,
            &serde_json::json!({"artists": [
                {"id": "542b9bd8-fd5b-4d40-b9dc-f7b37650086a", "name": "金元寿子", "sort-name": "Kanemoto, Hisako"},
            ]})
            .to_string(),
        );
        mb::save_search(
            &cache,
            "release",
            r#"release:("Sora" "no" "Woto" "Character" "Image" "Song" "Single" "Negaigoto" "Kimi" "to") AND arid:("542b9bd8-fd5b-4d40-b9dc-f7b37650086a")"#,
            &hit.to_string(),
        );
        let s = tag_candidates(searching(&cache), &single_tracks, None, &split).unwrap();
        assert_eq!(s.value.method, Method::Tags);
        assert_eq!(s.value.found.len(), 1);
        assert_eq!(s.value.found[0].0, 99);
        assert_eq!(
            s.value.found[0].1.id,
            "1197e477-d345-4fe6-be16-1f11c2822f0c"
        );

        // Missing album whose artist has another release sharing only some words
        // (e.g. "Love Song" vs "Love Letter") must return empty rather than match.
        let missing_tracks = [local(
            1,
            &[("album", "Love Song"), ("album_artist", "金元寿子")],
        )];
        mb::save_search(
            &cache,
            "release",
            r#"release:"Love Song" AND (artist:"金元寿子" OR artistname:"金元寿子")"#,
            &poor.to_string(),
        );
        mb::save_search(
            &cache,
            "release",
            r#"release:("Love" "Song") AND arid:("542b9bd8-fd5b-4d40-b9dc-f7b37650086a")"#,
            &serde_json::json!({"releases": [
                found("99999999-9999-4999-8999-999999999999", "Love Letter", 100, 1, "2020-01-01"),
            ]})
            .to_string(),
        );
        let s = tag_candidates(searching(&cache), &missing_tracks, None, &split).unwrap();
        assert!(s.value.found.is_empty());

        // "Various Artists" must never run the loose term search across compilations.
        let va_tracks = [local(
            1,
            &[
                ("album", "Summer Hits 2020"),
                ("album_artist", "Various Artists"),
            ],
        )];
        mb::save_search(
            &cache,
            "release",
            r#"release:"Summer Hits 2020" AND (artist:"Various Artists" OR artistname:"Various Artists")"#,
            &poor.to_string(),
        );
        mb::save_search(
            &cache,
            "artist",
            r#"artist:"Various Artists" OR sortname:"Various Artists" OR alias:"Various Artists""#,
            &serde_json::json!({"artists": [
                {"id": mb::VARIOUS_ARTISTS, "name": "Various Artists", "sort-name": "Various Artists"},
            ]})
            .to_string(),
        );
        mb::save_search(
            &cache,
            "release",
            &format!(
                r#"release:("Summer" "Hits" "2020") AND arid:("{}")"#,
                mb::VARIOUS_ARTISTS
            ),
            &serde_json::json!({"releases": [
                found("88888888-8888-4888-8888-888888888888", "Summer Hits", 100, 1, "2020-01-01"),
            ]})
            .to_string(),
        );
        let s = tag_candidates(searching(&cache), &va_tracks, None, &split).unwrap();
        assert!(s.value.found.is_empty());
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
        let tracks = [
            local(1, &[("track_number", "1"), ("title", "Untitled")]),
            local(
                2,
                &[("track_number", "2"), ("title", "Arigato (Thank you)")],
            ),
        ];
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
        let track = |artist: &str| {
            [
                local(10, &[("track_number", "1"), ("title", "Thaw")]),
                local(
                    11,
                    &[
                        ("track_number", "2"),
                        ("title", "Don’t Look Back"),
                        ("artist", artist),
                        ("album_artist", "4ikai"),
                    ],
                ),
            ]
        };
        let out = suggestions(&track("4ikai ft. Rin (CV: Riho)"), &r, None, &split);
        let t = &out[1];
        // Split alike, the credits agree, whatever joined them.
        assert!(find(t, "artist").is_none());
        let album_artist = find(t, "album_artist").unwrap();
        assert_eq!(album_artist.current.as_deref(), Some("4ikai"));
        assert_eq!(album_artist.value, "4ikai;Rin;Riho");
        assert_eq!(find(t, "artists").unwrap().value, "4ikai;Rin;Riho");
        // Sort names sort the whole credit.
        assert_eq!(find(t, "artist_sort").unwrap().value, "Aikai feat. Riho");

        let out = suggestions(&track("4ikai"), &r, None, &split);
        let artist = find(&out[1], "artist").unwrap();
        assert_eq!(artist.current.as_deref(), Some("4ikai"));
        assert_eq!(artist.value, "4ikai;Rin;Riho");
        // The tag as the album has it now, split as the import would.
        let out = suggestions(&track("Rin (CV. Riho)"), &r, None, &split);
        assert_eq!(
            find(&out[1], "artist").unwrap().current.as_deref(),
            Some("Rin;Riho")
        );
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
        let tracks = [
            local(10, &[("track_number", "1"), ("title", "Thaw (Live)")]),
            local(11, &[("track_number", "2"), ("title", "Don’t Look Back")]),
        ];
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
        let mut first = local(
            10,
            &[
                ("title", "Thaw (Original Mix)"),
                ("artist", "4ikai"),
                ("album", "Thaw"),
                ("date", "2015"),
                ("genre", "Electronic"),
                ("track_number", "1"),
            ],
        );
        first
            .recordings
            .push(("rec-1".into(), "acoustid-1".into(), 0.98));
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
        assert_eq!(find(t, "acoustid").unwrap().value, "acoustid-1");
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
        let romanized = release();
        let mut original = release();
        original.title = "雪解け".into();
        original.media[0].tracks[0].title = "雪解け".into();
        original.media[0].tracks[1].title = "振り返らない".into();
        // The second title has no romanization: it stays in Japanese.
        let mut romanized_partly = romanized.clone();
        romanized_partly.media[0].tracks[0].title = "雪解け".into();

        let mut first = local(
            1,
            &[
                ("album", "雪解け "),
                ("title", "Thaw"),
                ("track_number", "1"),
            ],
        );
        first.recordings.push(("rec-1".into(), "a".into(), 1.0));
        let second = local(
            2,
            &[
                ("album", "Thaw"),
                ("title", "Don't Look Back"),
                ("track_number", "2"),
            ],
        );
        let out = suggestions(
            &[first, second],
            &romanized_partly,
            Some(&original),
            &Splitter::new(";", &[]),
        );

        // The tag is the original-script value: a pure romanization.
        let album = find(&out[0], "album").unwrap();
        assert_eq!(album.value, "Thaw");
        assert_eq!(album.original.as_deref(), Some("雪解け"));
        assert!(album.romanizes);
        // A tag that sorts A–Z is never traded for one that doesn't.
        assert!(find(&out[0], "title").is_none());
        // Already romanized, typographic apostrophe aside.
        assert!(find(&out[1], "album").is_none());
        assert!(find(&out[1], "title").is_none());
    }

    #[test]
    fn romanized_names_are_split_on_every_side() {
        let credit = |name: &str| -> Vec<mb::Credit> {
            serde_json::from_value(serde_json::json!([
                {"name": name, "joinphrase": "", "artist": {"id": "a-1", "sort-name": "Riho"}}
            ]))
            .unwrap()
        };
        let mut romanized = release();
        romanized.artist_credit = credit("Rin (CV. Riho)");
        let mut original = release();
        original.artist_credit = credit("凛 (CV. 里穂)");
        let first = local(1, &[("track_number", "1"), ("title", "Thaw")]);
        let second = local(
            2,
            &[
                ("track_number", "2"),
                ("title", "Don’t Look Back"),
                ("artist", "凛（CV：里穂）"),
            ],
        );
        let split = Splitter::new(";", &["(CV".into()]);
        let out = suggestions(&[first, second], &romanized, Some(&original), &split);
        let artist = find(&out[1], "artist").unwrap();
        assert_eq!(artist.value, "Rin;Riho");
        assert_eq!(artist.current.as_deref(), Some("凛;里穂"));
        assert_eq!(artist.original.as_deref(), Some("凛;里穂"));
        assert!(artist.romanizes);
    }

    #[test]
    fn sort_names_follow_their_artist() {
        let mut ours = local(
            1,
            &[
                ("artist", "Someone Else"),
                ("album_artist", "Another Artist"),
                ("track_number", "1"),
            ],
        );
        ours.recordings.push(("rec-1".into(), "a".into(), 1.0));
        let theirs = local(2, &[("track_number", "2")]);
        let out = suggestions(&[ours, theirs], &release(), None, &Splitter::new(";", &[]));
        // The artist and album_artist differ: sort names are still offered so
        // accepting the artist writes them too, but marked `follows_artist` so
        // they aren't auto-ticked on their own.
        assert!(find(&out[0], "artist").is_some());
        let sort0 = find(&out[0], "artist_sort").unwrap();
        assert_eq!(sort0.value, "Aikai");
        assert!(sort0.follows_artist);
        assert!(find(&out[0], "album_artist").is_some());
        let aa_sort0 = find(&out[0], "album_artist_sort").unwrap();
        assert_eq!(aa_sort0.value, "Aikai");
        assert!(aa_sort0.follows_artist);
        // Empty artist: both come from MusicBrainz as standalone fills.
        let sort1 = find(&out[1], "artist_sort").unwrap();
        assert_eq!(sort1.value, "Aikai");
        assert!(!sort1.follows_artist);
        let aa_sort1 = find(&out[1], "album_artist_sort").unwrap();
        assert_eq!(aa_sort1.value, "Aikai");
        assert!(!aa_sort1.follows_artist);

        // When a differing parent artist isn't suggested at all (local Latin
        // kept over non-Latin MusicBrainz credit), its sort name is dropped.
        let mut jp = release();
        jp.media[0].tracks[0].artist_credit = serde_json::from_str(
            r#"[{"name": "ぎが", "joinphrase": "", "artist": {"id": "g", "sort-name": "Giga"}}]"#,
        )
        .unwrap();
        let latin = local(1, &[("artist", "Reol"), ("track_number", "1")]);
        let kept = suggestions(&[latin], &jp, Some(&jp), &Splitter::new(";", &[]));
        assert!(find(&kept[0], "artist").is_none());
        assert!(find(&kept[0], "artist_sort").is_none());
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn sort_names_are_suggested_for_romanized_artists() {
        let credit = |name: &str, sort: &str| -> Vec<mb::Credit> {
            serde_json::from_value(serde_json::json!([
                {"name": name, "joinphrase": "", "artist": {"id": "a-1", "sort-name": sort}}
            ]))
            .unwrap()
        };
        let mut romanized = release();
        romanized.artist_credit = credit("Giga", "Giga");
        romanized.media[0].tracks[0].artist_credit = credit("Rin (CV. Riho)", "Riho");
        romanized.media[0].tracks[1].artist_credit = credit("Giga", "Giga");

        let mut original = release();
        original.artist_credit = credit("ギガP", "Giga");
        original.media[0].tracks[0].artist_credit = credit("凛 (CV. 里穂)", "Riho");
        original.media[0].tracks[1].artist_credit = credit("ギガ", "Giga");

        // Track 1 has MusicBrainz's original-script artist & album_artist (with fullwidth punctuation).
        let romanized_track = local(
            1,
            &[
                ("track_number", "1"),
                ("title", "Thaw"),
                ("album_artist", "ギガP"),
                ("artist", "凛（CV：里穂）"),
            ],
        );
        // Track 2 has a genuinely different artist ("Reol" vs "ギガ" -> "Giga"),
        // while its album_artist is whitespace-only (treated as empty).
        let differing_track = local(
            2,
            &[
                ("track_number", "2"),
                ("title", "Don’t Look Back"),
                ("album_artist", "   "),
                ("artist", "Reol"),
            ],
        );
        let split = Splitter::new(";", &["(CV".into()]);
        let out = suggestions(
            &[romanized_track, differing_track],
            &romanized,
            Some(&original),
            &split,
        );
        assert!(find(&out[0], "artist").unwrap().romanizes);
        assert_eq!(find(&out[0], "artist_sort").unwrap().value, "Riho");
        assert!(find(&out[0], "album_artist").unwrap().romanizes);
        assert_eq!(find(&out[0], "album_artist_sort").unwrap().value, "Giga");

        // Genuinely differing artist marks artist_sort as follows_artist, while
        // whitespace-only album_artist fills album_artist_sort standalone.
        assert!(!find(&out[1], "artist").unwrap().romanizes);
        let diff_sort = find(&out[1], "artist_sort").unwrap();
        assert_eq!(diff_sort.value, "Giga");
        assert!(diff_sort.follows_artist);
        let aa_sort = find(&out[1], "album_artist_sort").unwrap();
        assert_eq!(aa_sort.value, "Giga");
        assert!(!aa_sort.follows_artist);
    }

    #[test]
    fn numbers_only_pair_on_a_release_shaped_like_the_album() {
        let tracks = [
            local(1, &[("title", "Intro"), ("track_number", "1")]),
            local(2, &[("title", "Outro"), ("track_number", "2")]),
            local(3, &[("title", "Bonus"), ("track_number", "3")]),
        ];
        let out = suggestions(&tracks, &release(), None, &Splitter::new(";", &[]));
        assert!(out.iter().all(|t| t.via.is_none()));
        assert!(find(&out[0], "title").is_none());
    }

    #[test]
    fn pairs_by_title_and_leaves_strays_with_album_values() {
        let tracks = [
            local(1, &[("title", "don't look back")]),
            local(2, &[("title", "Bonus")]),
        ];
        let out = suggestions(&tracks, &release(), None, &Splitter::new(";", &[]));
        assert_eq!(out[0].via, Some(Via::Title));
        assert_eq!(out[0].position.as_deref(), Some("2"));
        assert_eq!(out[1].via, None);
        assert!(find(&out[1], "title").is_none());
        assert_eq!(find(&out[1], "album").unwrap().value, "Thaw");
    }

    #[test]
    fn acoustid_picks_the_release_most_tracks_are_on() {
        let lookup: Vec<AcoustResult> = serde_json::from_str(
            r#"[{"id": "a1", "score": 0.97, "recordings": [{"id": "rec-1", "releases": [
                {"id": "single", "title": "Thaw", "track_count": 2, "mediums": [{"position": 1, "format": "Digital Media", "tracks": [{"position": 1}]}]},
                {"id": "best-of", "title": "Best Of", "track_count": 20, "mediums": [{"position": 1, "format": "CD", "tracks": [{"position": 7}]}]}
            ]}]}]"#,
        )
        .unwrap();
        let second: Vec<AcoustResult> = serde_json::from_str(
            r#"[{"id": "a2", "score": 0.9, "recordings": [{"id": "rec-2", "releases": [
                {"id": "single", "title": "Thaw", "track_count": 2, "mediums": []}
            ]}]}]"#,
        )
        .unwrap();
        let tracks = [local(1, &[("album", "Thaw")]), local(2, &[])];
        let (candidates, trusted) =
            audio_candidates(&tracks, &[lookup, second], &Splitter::default());
        assert!(trusted);
        assert_eq!(candidates[0].id, "single");
        assert_eq!(candidates[0].matched, 2);
        assert_eq!(candidates[1].id, "best-of");
        assert_eq!(candidates[1].format.as_deref(), Some("CD"));

        let (none, trusted) =
            audio_candidates(&tracks, &[Vec::new(), Vec::new()], &Splitter::default());
        assert!(none.is_empty() && !trusted);
    }

    #[test]
    fn equal_releases_rank_the_same_every_time() {
        // Two releases every track is on: their sums of scores must come out
        // exactly equal, so the stable order picks, not rounding.
        let n = 60;
        let results: Vec<Vec<AcoustResult>> = (0..n)
            .map(|i| {
                let score = 0.5 + f64::from(i * 37 % 50) / 101.0;
                serde_json::from_str(&format!(
                    r#"[{{"id": "a{i}", "score": {score}, "recordings": [{{"id": "rec-{i}", "releases": [
                        {{"id": "b", "title": "Album", "track_count": {n}}},
                        {{"id": "a", "title": "Album", "track_count": {n}}}
                    ]}}]}}]"#
                ))
                .unwrap()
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
        let lookup: Vec<AcoustResult> = serde_json::from_str(
            r#"[{"id": "a1", "score": 1.0, "recordings": [{"id": "rec-1", "releases": [
                {"id": "pseudo", "title": "Nichijou Character song", "track_count": 1},
                {"id": "cd", "title": "日常のキャラクターソング", "track_count": 1, "date": {"year": 2011, "month": 10, "day": 26}}
            ]}]}]"#,
        )
        .unwrap();
        let (candidates, _) = audio_candidates(&[local(1, &[])], &[lookup], &Splitter::default());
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
        let lookup: Vec<AcoustResult> = serde_json::from_str(
            r#"[{"id": "a1", "score": 0.998, "recordings": [
                {"id": "rec-own", "artists": [{"name": "鈴木雅之", "joinphrase": " feat. "}, {"name": "伊原六花"}], "releases": [
                    {"id": "ep", "title": "ラブ・ドラマティック", "track_count": 5, "date": {"year": 2019}}]},
                {"id": "rec-cover", "artists": [{"name": "AmaLee"}], "releases": [
                    {"id": "cover", "title": "Love Dramatic", "track_count": 1, "date": {"year": 2020}}]}
            ]}]"#,
        )
        .unwrap();
        let split = Splitter::new(";", &["feat.".into()]);
        let own = [local(
            1,
            &[
                ("artist", "鈴木 雅之 feat. 伊原六花"),
                ("album_artist", "鈴木 雅之"),
                ("date", "2019"),
            ],
        )];
        let (candidates, trusted) = audio_candidates(&own, std::slice::from_ref(&lookup), &split);
        assert!(trusted);
        let ranked: Vec<_> = candidates
            .iter()
            .map(|c| (c.id.as_str(), c.artist.as_deref()))
            .collect();
        assert_eq!(
            ranked,
            [
                ("ep", Some("鈴木雅之 feat. 伊原六花")),
                ("cover", Some("AmaLee"))
            ]
        );
        // With no artist to go by, the exact track count still decides.
        let (candidates, _) = audio_candidates(&[local(1, &[("date", "2019")])], &[lookup], &split);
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
        let lookup: Vec<AcoustResult> = serde_json::from_str(
            r#"[{"id": "a1", "score": 0.998, "recordings": [
                {"id": "rec-own", "artists": [{"name": "4ikai"}], "releases": [
                    {"id": "ep", "title": "Thaw EP", "track_count": 5}]},
                {"id": "rec-cover", "artists": [{"name": "Someone"}], "releases": [
                    {"id": "cover", "title": "Thaw", "track_count": 2}]}
            ]}]"#,
        )
        .unwrap();
        let tracks = [
            local(1, &[("artist", "4ikai")]),
            local(2, &[("artist", "4ikai")]),
        ];
        // The other track unknown, or known by AcoustID but with no recording.
        let unlinked: Vec<AcoustResult> =
            serde_json::from_str(r#"[{"id": "a2", "score": 0.99}]"#).unwrap();
        for other in [Vec::new(), unlinked] {
            let results = [lookup.clone(), other];
            let (candidates, _) = audio_candidates(&tracks, &results, &Splitter::default());
            assert_eq!(candidates[0].id, "ep");
        }
    }

    #[test]
    fn releases_alike_but_for_which_track_agrees_tie() {
        let release: mb::AcoustRelease =
            serde_json::from_str(r#"{"id": "r", "track_count": 2}"#).unwrap();
        let tally = |agrees: usize| Tally {
            release: &release,
            scores: BTreeMap::from([(0, 0.9), (1, 0.95)]),
            credit: None,
            same: BTreeMap::from([(agrees, [0.9, 0.95][agrees])]),
            slots: HashSet::from([ReleaseSlot::Position(1, 1), ReleaseSlot::Position(1, 2)]),
        };
        let tracks = [local(1, &[]), local(2, &[])];
        assert_eq!(tally(0).rank(&tracks, 2), tally(1).rank(&tracks, 2));
    }

    #[test]
    fn an_artist_bonus_stays_with_the_recording_that_earned_it() {
        // On "mixed", the track's best match is someone else's recording;
        // its own artist's there matches less well than on "own".
        let lookup: Vec<AcoustResult> = serde_json::from_str(
            r#"[
                {"id": "a1", "score": 0.99, "recordings": [{"id": "r1", "artists": [{"name": "Someone"}],
                    "releases": [{"id": "mixed", "title": "M", "track_count": 1}]}]},
                {"id": "a2", "score": 0.55, "recordings": [{"id": "r2", "artists": [{"name": "4ikai"}],
                    "releases": [{"id": "mixed", "title": "M", "track_count": 1}]}]},
                {"id": "a3", "score": 0.9, "recordings": [{"id": "r3", "artists": [{"name": "4ikai"}],
                    "releases": [{"id": "own", "title": "O", "track_count": 1}]}]}
            ]"#,
        )
        .unwrap();
        let tracks = [local(1, &[("artist", "4ikai")])];
        let (candidates, _) = audio_candidates(&tracks, &[lookup], &Splitter::default());
        assert_eq!(candidates[0].id, "own");
    }

    #[test]
    fn one_agreeing_track_doesnt_outweigh_a_release_with_all_of_them() {
        // Twelve tracks, three recognized: "all" holds the three under
        // another spelling of the artist; "one" holds one, as tagged.
        let rec = |id: &str, artist: &str, release: &str| {
            format!(
                r#"{{"id": "{id}", "artists": [{{"name": "{artist}"}}], "releases": [{{"id": "{release}", "title": "{release}", "track_count": 12}}]}}"#
            )
        };
        let result = |recs: &[String]| -> Vec<AcoustResult> {
            let json = format!(
                r#"[{{"id": "a", "score": 1.0, "recordings": [{}]}}]"#,
                recs.join(",")
            );
            serde_json::from_str(&json).unwrap()
        };
        let spelled = "4ikai feat. Someone";
        let mut results = vec![
            result(&[rec("r0", spelled, "all"), rec("r0b", "4ikai", "one")]),
            result(&[rec("r1", spelled, "all")]),
            result(&[rec("r2", spelled, "all")]),
        ];
        results.resize(12, Vec::new());
        let tracks: Vec<Local> = (1..=12).map(|n| local(n, &[("artist", "4ikai")])).collect();
        let (candidates, trusted) = audio_candidates(&tracks, &results, &Splitter::new(";", &[]));
        assert_eq!(candidates[0].id, "all");
        assert!(trusted);
    }

    #[test]
    fn a_credit_is_compared_whole_and_split_too() {
        let lookup = |artists: &str| -> Vec<AcoustResult> {
            serde_json::from_str(&format!(
                r#"[{{"id": "a1", "score": 0.99, "recordings": [
                    {{"id": "rec-own", "artists": {artists}, "releases": [{{"id": "album", "title": "A", "track_count": 3}}]}},
                    {{"id": "rec-cover", "artists": [{{"name": "Someone"}}], "releases": [{{"id": "cover", "title": "A", "track_count": 1}}]}}
                ]}}]"#
            ))
            .unwrap()
        };
        let first = |artist: &str, artists: &str, split: &Splitter| {
            let (c, _) = audio_candidates(
                &[local(1, &[("artist", artist)])],
                &[lookup(artists)],
                split,
            );
            c[0].id.clone()
        };
        // A joint credit the rules don't split, as printed.
        let plain = Splitter::new(";", &[]);
        let joint = r#"[{"name": "4ikai", "joinphrase": " & "}, {"name": "Friend"}]"#;
        assert_eq!(first("4ikai & Friend", joint, &plain), "album");
        // A group's with its members, which the brackets keep whole.
        let group = r#"[{"name": "Unit", "joinphrase": "（"}, {"name": "Aki", "joinphrase": "、"},
            {"name": "Mio", "joinphrase": "、"}, {"name": "Rin", "joinphrase": "）"}]"#;
        assert_eq!(first("Unit (Aki; Mio; Rin)", group, &plain), "album");
        // But two names the rules part aren't one run together.
        assert_eq!(
            first("Black;Pink", r#"[{"name": "BLACKPINK"}]"#, &plain),
            "cover"
        );
        // One name of a credit the rules split: the featured singer alone.
        let feat = Splitter::new(";", &["feat.".into(), "(CV".into()]);
        assert_eq!(
            first(
                "伊原六花",
                r#"[{"name": "鈴木雅之", "joinphrase": " feat. "}, {"name": "伊原六花"}]"#,
                &feat
            ),
            "album"
        );
        assert_eq!(
            first("Riho", r#"[{"name": "Rin (CV. Riho)"}]"#, &feat),
            "album"
        );
        // Each name of a joint credit split, too.
        let both = r#"[{"name": "4ikai", "joinphrase": " & "}, {"name": "Rin (CV. Riho)"}]"#;
        assert_eq!(first("Rin", both, &feat), "album");
        // And the release a compilation is listed as is by its own artists.
        let compilation: Vec<AcoustResult> = serde_json::from_str(
            r#"[{"id": "a1", "score": 0.99, "recordings": [{"id": "r", "artists": [{"name": "4ikai"}], "releases": [
                {"id": "best", "title": "Best", "track_count": 20, "artists": [{"name": "Various Artists"}]}]}]}]"#,
        )
        .unwrap();
        let (c, _) = audio_candidates(&[local(1, &[])], &[compilation], &plain);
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
        let latin = Latin::new(&original, &romanized);

        assert_eq!(latin.title("ラブ・ドラマティック"), "Love Dramatic");
        let instrumental = latin.title("ラブ・ドラマティック (Instrumental)");
        assert_eq!(instrumental, "Love Dramatic (Instrumental)");
        assert_eq!(latin.title("Funky Flag"), "Funky Flag");
        assert_eq!(latin.title("かぐや様"), "かぐや様");
        let both = "Suzuki Masayuki feat. Ihara Rikka";
        assert_eq!(latin.artist("鈴木雅之 feat. 伊原六花"), both);
        assert_eq!(latin.artist("鈴木雅之feat.伊原六花"), both);
        // One of its artists alone, but not within another name or credit.
        assert_eq!(latin.artist("鈴木雅之"), "Suzuki Masayuki");
        assert_eq!(latin.artist("鈴木 雅之"), "Suzuki Masayuki");
        assert_eq!(latin.artist("鈴木雅之とその仲間"), "鈴木雅之とその仲間");
        assert_eq!(latin.artist("鈴木雅之 & 藤澤慶昌"), "鈴木雅之 & 藤澤慶昌");
        assert_eq!(latin.artist("Various Artists"), "Various Artists");

        // A title read two ways is left as it is.
        original.media[0].tracks[0].title = "明日".into();
        original.media[0].tracks[1].title = "明日".into();
        romanized.media[0].tracks[0].title = "Ashita".into();
        romanized.media[0].tracks[1].title = "Asu".into();
        let latin = Latin::new(&original, &romanized);
        assert_eq!(latin.title("明日"), "明日");
        assert_eq!(latin.title("ラブ・ドラマティック"), "Love Dramatic");

        // Spaces count between Latin words; and a credit with no reading
        // has none, however spaced.
        original.artist_credit = serde_json::from_str(
            r#"[{"name": "雪", "joinphrase": " feat. ", "artist": {"id": "y"}},
                {"name": "A B", "artist": {"id": "a"}}]"#,
        )
        .unwrap();
        romanized.artist_credit = original.artist_credit.clone();
        romanized.artist_credit[0].name = "Yuki".into();
        original.media[0].tracks[0].artist_credit =
            serde_json::from_str(r#"[{"name": "山田 太郎", "artist": {"id": "t"}}]"#).unwrap();
        romanized.media[0].tracks[0].artist_credit =
            original.media[0].tracks[0].artist_credit.clone();
        let latin = Latin::new(&original, &romanized);
        assert_eq!(latin.artist("雪 feat. A B"), "Yuki feat. A B");
        assert_eq!(latin.artist("雪feat.A B"), "Yuki feat. A B");
        assert_eq!(latin.artist("雪 feat. AB"), "雪 feat. AB");
        assert_eq!(credit_key("雪 feat. Ａ Ｂ"), "雪feat.Ａ Ｂ");
        assert_eq!(credit_key("雪 feat. Mỹ Tâm"), "雪feat.Mỹ Tâm");
        let decomposed = "雪 feat. My\u{303} Tâm";
        assert_eq!(credit_key(decomposed), "雪feat.My\u{303} Tâm");
        assert_eq!(credit_key("雪 \u{a789} A"), "雪\u{a789}A");
        assert_eq!(latin.artist("山田太郎"), "山田太郎");
    }

    #[test]
    fn a_release_by_someone_else_is_flagged() {
        let release = release();
        let split = Splitter::new(";", &[]);
        let flag = |release: &Release, values: &[(&'static str, &str)]| {
            let mut track = local(1, values);
            track.recordings = vec![("rec-1".into(), "a1".into(), 1.0)];
            let tracks = [track];
            let mapped = map_tracks(&tracks, release, None, false);
            other_artist(&tracks, release, &None, &mapped, &split)
        };
        // As credited, or by its sort name: the album's own.
        assert_eq!(flag(&release, &[("artist", "4ikai")]), None);
        assert_eq!(flag(&release, &[("artist", "Aikai")]), None);
        // Someone else's, then; and with no artist tag, nothing to go by.
        assert_eq!(
            flag(&release, &[("artist", "AmaLee")]).as_deref(),
            Some("4ikai")
        );
        assert_eq!(flag(&release, &[]), None);

        // A compilation: "Various Artists" on both sides says nothing; the
        // track's credit (an alias of its artist, here) decides.
        let mut various: Release = release.clone();
        various.artist_credit = serde_json::from_str(
            r#"[{"name": "Various Artists", "artist": {"id": "89ad4ac3-39f7-470e-963a-56509c546377"}}]"#,
        )
        .unwrap();
        various.media[0].tracks[0].artist_credit = serde_json::from_str(
            r#"[{"name": "汐れいら", "artist": {"id": "c9c4b066", "sort-name": "Ushio, Reira", "aliases": [{"name": "Reira Ushio"}]}}]"#,
        )
        .unwrap();
        let va = [("album_artist", "Various Artists")];
        assert_eq!(flag(&various, &[va[0], ("artist", "Reira Ushio")]), None);
        assert_eq!(
            flag(&various, &[va[0], ("artist", "AmaLee")]).as_deref(),
            Some("汐れいら")
        );
        assert_eq!(flag(&various, &va), None);
        // Credited to "Various Artists" alone, whose aliases ("VA") aren't
        // the album's: a performer the files name isn't credited.
        various.artist_credit[0].artist.aliases =
            serde_json::from_str(r#"[{"name": "VA"}]"#).unwrap();
        various.media[0].tracks[0].artist_credit.clear();
        let alone = Some("Various Artists");
        assert_eq!(flag(&various, &[("album_artist", "VA")]).as_deref(), alone);
        assert_eq!(
            flag(&various, &[va[0], ("artist", "AmaLee")]).as_deref(),
            alone
        );
        // Nor is it printed as "VA" when the files say "VA" too.
        various.artist_credit[0].name = "VA".into();
        let vs = [("album_artist", "VA"), ("artist", "AmaLee")];
        assert_eq!(flag(&various, &vs).as_deref(), Some("VA"));
        let reordered = [("album_artist", "Artists, Various"), ("artist", "AmaLee")];
        assert_eq!(flag(&various, &reordered).as_deref(), Some("VA"));
        let unspaced = [("album_artist", "Artists,Various"), ("artist", "AmaLee")];
        assert_eq!(flag(&various, &unspaced).as_deref(), Some("VA"));
        assert_eq!(flag(&various, &unspaced[..1]), None);
        // Printed blank, it's still a credit.
        various.artist_credit[0].name.clear();
        let other = Some("another artist");
        assert_eq!(flag(&various, &[("artist", "AmaLee")]).as_deref(), other);
        // Between two others, it doesn't join them into a third.
        various.artist_credit = serde_json::from_str(&format!(
            r#"[{{"name": "Black", "joinphrase": " & ", "artist": {{"id": "b"}}}},
                {{"name": "Various Artists", "joinphrase": " & ", "artist": {{"id": "{}"}}}},
                {{"name": "Pink", "artist": {{"id": "p"}}}}]"#,
            mb::VARIOUS_ARTISTS
        ))
        .unwrap();
        let black = Some("Black & Various Artists & Pink");
        assert_eq!(flag(&various, &[("artist", "BLACKPINK")]).as_deref(), black);

        // A sort name is one name, whatever parts names: "Bush, Kate" isn't
        // the band "Bush".
        let mut kate = release.clone();
        let credit: Vec<mb::Credit> = serde_json::from_str(
            r#"[{"name": "Kate Bush", "artist": {"id": "k", "sort-name": "Bush, Kate"}}]"#,
        )
        .unwrap();
        kate.artist_credit = credit.clone();
        kate.media[0].tracks[0].artist_credit = credit;
        let commas = Splitter::new(",", &[]);
        let by = |artist: &str| {
            let mut track = local(1, &[("artist", artist)]);
            track.recordings = vec![("rec-1".into(), "a1".into(), 1.0)];
            let tracks = [track];
            let mapped = map_tracks(&tracks, &kate, None, false);
            other_artist(&tracks, &kate, &None, &mapped, &commas)
        };
        assert_eq!(by("Bush").as_deref(), Some("Kate Bush"));
        assert_eq!(by("Kate Bush"), None);

        // No credit on either the release or the track: nothing to compare.
        let mut bare = release.clone();
        bare.artist_credit.clear();
        bare.media[0].tracks[0].artist_credit.clear();
        assert_eq!(flag(&bare, &[("artist", "4ikai")]), None);
        // Nor with artists credited by no name at all.
        bare.artist_credit =
            serde_json::from_str(r#"[{"name": "", "artist": {"id": "x"}}]"#).unwrap();
        assert_eq!(flag(&bare, &[("artist", "4ikai")]), None);
        bare.artist_credit = serde_json::from_str(
            r#"[{"name": "", "joinphrase": " & ", "artist": {"id": "x"}}, {"name": "", "artist": {"id": "y"}}]"#,
        )
        .unwrap();
        assert_eq!(flag(&bare, &[("artist", "4ikai")]), None);
    }

    /// The release's tracks and discs `tracks` lack, paired as identify pairs them.
    fn lacking(
        tracks: &[Local],
        release: &Release,
        original: Option<&Release>,
    ) -> (Vec<ReleaseTrack>, Vec<ReleaseDisc>) {
        unpaired(release, &map_tracks(tracks, release, original, false))
    }

    #[test]
    fn the_releases_tracks_the_album_lacks_are_listed() {
        let tracks = [local(1, &[("title", "Thaw"), ("track_number", "1")])];
        let (missing, discs) = lacking(&tracks, &release(), None);
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0].position, "2");
        assert_eq!(missing[0].title, "Don’t Look Back");
        assert_eq!(missing[0].length_ms, Some(200000));
        assert!(discs.is_empty());
        // Every track there: nothing.
        let tracks = [
            local(1, &[("title", "Thaw"), ("track_number", "1")]),
            local(2, &[("title", "Don't Look Back"), ("track_number", "2")]),
        ];
        let (missing, discs) = lacking(&tracks, &release(), None);
        assert!(missing.is_empty() && discs.is_empty());
    }

    #[test]
    fn nothing_paired_says_nothing_about_what_the_album_lacks() {
        let tracks = [local(1, &[("title", "Something else")])];
        let (missing, discs) = lacking(&tracks, &release(), None);
        assert!(missing.is_empty() && discs.is_empty());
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
            local(
                1,
                &[
                    ("title", "Thaw"),
                    ("track_number", "1"),
                    ("disc_number", "1"),
                ],
            ),
            local(
                2,
                &[
                    ("title", "Bonus"),
                    ("track_number", "1"),
                    ("disc_number", "3"),
                ],
            ),
        ];
        let (missing, discs) = lacking(&tracks, &r, None);
        let positions: Vec<&str> = missing.iter().map(|m| m.position.as_str()).collect();
        assert_eq!(positions, ["1-2"]);
        assert_eq!(discs.len(), 1);
        assert_eq!(discs[0].position, 2);
        assert_eq!(discs[0].format.as_deref(), Some("DVD-Video"));
        assert_eq!(discs[0].tracks, 2);
    }

    #[test]
    fn a_romanized_release_lists_the_titles_as_shown() {
        let original = release();
        let mut romanized = release();
        romanized.media[0].tracks[1].title = "Romanized".into();
        // Paired by the original's title.
        let tracks = [local(1, &[("title", "Don’t Look Back")])];
        let (missing, _) = lacking(&tracks, &romanized, Some(&original));
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0].title, "Thaw");
        let tracks = [local(1, &[("title", "Thaw")])];
        let (missing, _) = lacking(&tracks, &romanized, Some(&original));
        assert_eq!(missing[0].title, "Romanized");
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
        let tracks = [local(
            1,
            &[
                ("title", "Thaw"),
                ("track_number", "1"),
                ("disc_number", "2"),
            ],
        )];
        let mapped = map_tracks(&tracks, &r, None, false);
        assert_eq!(mapped[0], Some((1, 0, Via::Title)));
        let (missing, discs) = unpaired(&r, &mapped);
        let positions: Vec<&str> = missing.iter().map(|m| m.position.as_str()).collect();
        assert_eq!(positions, ["2-2"]);
        assert_eq!(discs.len(), 1);
        assert_eq!(discs[0].position, 1);
        // Without a disc number, the first.
        let tracks = [local(1, &[("title", "Thaw")])];
        assert_eq!(
            map_tracks(&tracks, &r, None, false)[0],
            Some((0, 0, Via::Title))
        );
    }

    #[test]
    fn a_disc_with_a_count_and_no_tracklist_is_counted() {
        let mut r = release();
        r.media.push(
            serde_json::from_str(r#"{"position": 2, "format": "DVD-Video", "track-count": 5}"#)
                .unwrap(),
        );
        assert_eq!(summary(&r).track_count, 7);
        let tracks = [
            local(1, &[("title", "Thaw"), ("track_number", "1")]),
            local(2, &[("title", "Don't Look Back"), ("track_number", "2")]),
        ];
        let (missing, discs) = lacking(&tracks, &r, None);
        assert!(missing.is_empty());
        assert_eq!(discs.len(), 1);
        assert_eq!((discs[0].position, discs[0].tracks), (2, 5));
        // A disc it doesn't list makes the release bigger than the tracks it
        // lists, so numbers alone don't pair; with an empty disc they do.
        let numbered = [
            local(1, &[("track_number", "1"), ("disc_number", "1")]),
            local(2, &[("track_number", "2"), ("disc_number", "1")]),
        ];
        let with_disc = |json: &str| {
            let mut r = release();
            r.media.push(serde_json::from_str(json).unwrap());
            map_tracks(&numbered, &r, None, false)
        };
        let unlisted = with_disc(r#"{"position": 2, "track-count": 1}"#);
        assert!(unlisted.iter().all(|m| m.is_none()));
        let empty = with_disc(r#"{"position": 2, "track-count": 0}"#);
        assert!(empty.iter().all(|m| m.is_some()));
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn auto_pick_replaces_pseudo_release_with_official_and_keeps_romanization() {
        let pseudo_id = "f109dcbc-6632-4ecb-b545-788e71605bf1";
        let official_id = "398c02bd-5042-40e7-bbd5-abac7258deb7";
        let official_json = format!(
            r#"{{
                "id": "{official_id}",
                "title": "ルミナス",
                "status": "Official",
                "date": "2012-10-10",
                "country": "JP",
                "text-representation": {{"language": "jpn", "script": "Jpan"}},
                "artist-credit": [{{"name": "ClariS", "artist": {{"id": "claris", "sort-name": "ClariS"}}}}],
                "label-info": [{{"catalog-number": "SECL-1193", "label": {{"name": "SME Records"}}}}],
                "relations": [{{
                    "type": "transl-tracklisting",
                    "direction": "forward",
                    "release": {{"id": "{pseudo_id}", "title": "Luminous", "text-representation": {{"language": "jpn", "script": "Latn"}}}}
                }}],
                "media": [{{"position": 1, "format": "CD", "track-count": 2, "tracks": [
                    {{"id": "ot1", "position": 1, "title": "ルミナス", "recording": {{"id": "rec-1"}}}},
                    {{"id": "ot2", "position": 2, "title": "フレンド", "recording": {{"id": "rec-2"}}}}
                ]}}]
            }}"#
        );
        let pseudo_json = format!(
            r#"{{
                "id": "{pseudo_id}",
                "title": "Luminous",
                "status": "Pseudo-Release",
                "text-representation": {{"language": "jpn", "script": "Latn"}},
                "artist-credit": [{{"name": "ClariS", "artist": {{"id": "claris", "sort-name": "ClariS"}}}}],
                "relations": [{{
                    "type": "transl-tracklisting",
                    "direction": "backward",
                    "release": {{"id": "{official_id}", "title": "ルミナス", "text-representation": {{"language": "jpn", "script": "Jpan"}}}}
                }}],
                "media": [{{"position": 1, "format": "CD", "track-count": 2, "tracks": [
                    {{"id": "pt1", "position": 1, "title": "Luminous", "recording": {{"id": "rec-1"}}}},
                    {{"id": "pt2", "position": 2, "title": "Friends", "recording": {{"id": "rec-2"}}}}
                ]}}]
            }}"#
        );
        let official: Release = serde_json::from_str(&official_json).unwrap();
        let pseudo: Release = serde_json::from_str(&pseudo_json).unwrap();

        let make_evidence = |candidates: Vec<Candidate>, stored: Vec<Release>| {
            let mut releases = HashMap::new();
            for r in stored {
                releases.insert(
                    r.id.clone(),
                    mb::Answer {
                        value: Arc::new(r),
                        saved: None,
                    },
                );
            }
            let mut t1 = local(1, &[("album", "Luminous"), ("track_number", "1")]);
            t1.recordings.push(("rec-1".into(), "a1".into(), 1.0));
            let mut t2 = local(2, &[("album", "Luminous"), ("track_number", "2")]);
            t2.recordings.push(("rec-2".into(), "a2".into(), 1.0));
            let auto_release = candidates.first().map(|c| c.id.clone());
            Evidence {
                tracks: vec![t1, t2],
                candidates,
                auto_release,
                unmatched_note: None,
                method: Method::Acoustid,
                fingerprinted: 2,
                recognized: 2,
                notes: Vec::new(),
                fresh: false,
                saved: None,
                releases: Mutex::new(releases),
            }
        };
        let cand = |id: &str, title: &str, date: Option<&str>| Candidate {
            id: id.into(),
            title: title.into(),
            artist: Some("ClariS".into()),
            date: date.map(str::to_string),
            country: date.map(|_| "JP".into()),
            format: Some("CD".into()),
            track_count: Some(2),
            matched: 2,
        };
        let split = Splitter::default();
        let noop = |_: Step| {};

        // 1. Backward-linked Official release in candidates: auto-pick switches to
        // Official, promotes it to candidates[0], and romanizes via the Pseudo-Release.
        let ev = make_evidence(
            vec![
                cand(pseudo_id, "Luminous", None),
                cand(official_id, "ルミナス", Some("2012-10-10")),
            ],
            vec![pseudo.clone(), official.clone()],
        );
        let got = suggest(
            &ev,
            None,
            pseudo_id,
            false,
            Some(romanize::Options::default()),
            &split,
            &noop,
        )
        .unwrap();
        assert_eq!(got.release.as_ref().unwrap().id, official_id);
        assert_eq!(got.candidates[0].id, official_id);
        assert!(
            got.notes.iter().any(|n| n.contains("pseudo-release")),
            "notes={:?}",
            got.notes
        );
        assert_eq!(
            got.romanization
                .as_ref()
                .and_then(|r| r.tracklist.as_ref())
                .map(|t| t.id.as_str()),
            Some(pseudo_id)
        );
        assert_eq!(find(&got.tracks[0], "title").unwrap().value, "Luminous");
        assert_eq!(
            find(&got.tracks[0], "catalog_number").unwrap().value,
            "SECL-1193"
        );
        // With Prefer English off, auto-pick still picks Official (in original script).
        let raw = suggest(&ev, None, pseudo_id, false, None, &split, &noop).unwrap();
        assert_eq!(raw.release.as_ref().unwrap().id, official_id);
        assert_eq!(find(&raw.tracks[0], "title").unwrap().value, "ルミナス");

        // 2. Manual selection (chosen=true) respects the user picking the Pseudo-Release.
        let manual = suggest(
            &ev,
            None,
            pseudo_id,
            true,
            Some(romanize::Options::default()),
            &split,
            &noop,
        )
        .unwrap();
        assert_eq!(manual.release.as_ref().unwrap().id, pseudo_id);
        assert!(manual.notes.is_empty());

        // 2b. An album whose own mb_release_id tag already names the Pseudo-Release keeps it.
        let mut ev_tagged = make_evidence(
            vec![
                cand(pseudo_id, "Luminous", None),
                cand(official_id, "ルミナス", Some("2012-10-10")),
            ],
            vec![pseudo.clone(), official.clone()],
        );
        for t in &mut ev_tagged.tracks {
            t.values.insert("mb_release_id".into(), pseudo_id.into());
        }
        let kept = suggest(
            &ev_tagged,
            None,
            pseudo_id,
            false,
            Some(romanize::Options::default()),
            &split,
            &noop,
        )
        .unwrap();
        assert_eq!(kept.release.as_ref().unwrap().id, pseudo_id);

        // 3. Backward-linked Official release not in candidates still resolves and inserts at 0,
        // and promote_candidate keeps subsequent Prefer English toggles on Official.
        let mut ev_missing = make_evidence(
            vec![cand(pseudo_id, "Luminous", None)],
            vec![pseudo.clone(), official.clone()],
        );
        let got = suggest(
            &ev_missing,
            None,
            pseudo_id,
            false,
            Some(romanize::Options::default()),
            &split,
            &noop,
        )
        .unwrap();
        assert_eq!(got.release.as_ref().unwrap().id, official_id);
        assert_eq!(got.candidates[0].id, official_id);
        assert_eq!(find(&got.tracks[0], "title").unwrap().value, "Luminous");
        ev_missing.promote_candidate(official_id);
        assert_eq!(ev_missing.candidates[0].id, official_id);
        assert_eq!(ev_missing.candidates[0].title, "ルミナス");
        let toggled = suggest(
            &ev_missing,
            None,
            &ev_missing.candidates[0].id,
            false,
            None,
            &split,
            &noop,
        )
        .unwrap();
        assert_eq!(toggled.release.as_ref().unwrap().id, official_id);
        assert_eq!(find(&toggled.tracks[0], "title").unwrap().value, "ルミナス");

        // 4. Unlinked Pseudo-Release falls back to a dated Official candidate sharing recordings,
        // and still reuses the Pseudo-Release for romanization.
        let mut unlinked_pseudo = pseudo.clone();
        unlinked_pseudo.relations.clear();
        let mut unlinked_official = official.clone();
        unlinked_official.relations.clear();
        let ev_unlinked = make_evidence(
            vec![
                cand(pseudo_id, "Luminous", None),
                cand(official_id, "ルミナス", Some("2012-10-10")),
            ],
            vec![unlinked_pseudo.clone(), unlinked_official.clone()],
        );
        let got = suggest(
            &ev_unlinked,
            None,
            pseudo_id,
            false,
            Some(romanize::Options::default()),
            &split,
            &noop,
        )
        .unwrap();
        assert_eq!(got.release.as_ref().unwrap().id, official_id);
        assert_eq!(find(&got.tracks[0], "title").unwrap().value, "Luminous");

        // 4b. A backward-linked Pseudo-Release target or an unlinked dated candidate
        // sharing fewer than half the recordings is rejected, keeping the Pseudo-Release.
        let mut other_pseudo = pseudo.clone();
        other_pseudo.id = "aaaa1111-1111-4111-8111-111111111111".into();
        other_pseudo.relations.clear();
        let mut pseudo_to_pseudo = pseudo.clone();
        pseudo_to_pseudo.relations[0].release.as_mut().unwrap().id = other_pseudo.id.clone();
        let mut unrelated_official = unlinked_official.clone();
        unrelated_official.id = "bbbb2222-2222-4222-8222-222222222222".into();
        for t in &mut unrelated_official.media[0].tracks {
            t.recording.as_mut().unwrap().id = "other-rec".into();
        }
        let ev_rejected = make_evidence(
            vec![
                cand(pseudo_id, "Luminous", None),
                cand(&other_pseudo.id, "Luminous", None),
                cand(&unrelated_official.id, "Other", Some("2012-10-10")),
            ],
            vec![pseudo_to_pseudo, other_pseudo, unrelated_official],
        );
        let got = suggest(
            &ev_rejected,
            None,
            pseudo_id,
            false,
            Some(romanize::Options::default()),
            &split,
            &noop,
        )
        .unwrap();
        assert_eq!(got.release.as_ref().unwrap().id, pseudo_id);

        // 4c. Multiple backward-linked originals: the candidate whose track count matches
        // is tried before a larger edition, and at most 3 targets are tried.
        let mut deluxe = official.clone();
        deluxe.id = "cccc3333-3333-4333-8333-333333333333".into();
        let mut multi_pseudo = pseudo.clone();
        multi_pseudo.relations = serde_json::from_str(&format!(
            r#"[
                {{"type": "transl-tracklisting", "direction": "backward", "release": {{"id": "{}", "title": "Deluxe"}}}},
                {{"type": "transl-tracklisting", "direction": "backward", "release": {{"id": "{official_id}", "title": "ルミナス"}}}}
            ]"#,
            deluxe.id
        ))
        .unwrap();
        let mut deluxe_cand = cand(&deluxe.id, "Deluxe", Some("2012-10-10"));
        deluxe_cand.track_count = Some(4);
        let ev_multi = make_evidence(
            vec![
                cand(pseudo_id, "Luminous", None),
                deluxe_cand,
                cand(official_id, "ルミナス", Some("2012-10-10")),
            ],
            vec![multi_pseudo, deluxe, official.clone()],
        );
        let got = suggest(
            &ev_multi,
            None,
            pseudo_id,
            false,
            Some(romanize::Options::default()),
            &split,
            &noop,
        )
        .unwrap();
        assert_eq!(got.release.as_ref().unwrap().id, official_id);

        // 4d. At most 3 replacement candidates are tried (4th official target is not fetched).
        let mut capped_pseudo = pseudo.clone();
        capped_pseudo.relations = serde_json::from_str(&format!(
            r#"[
                {{"type": "transl-tracklisting", "direction": "backward", "release": {{"id": "dddd1111-1111-4111-8111-111111111111", "title": "P1"}}}},
                {{"type": "transl-tracklisting", "direction": "backward", "release": {{"id": "dddd2222-2222-4222-8222-222222222222", "title": "P2"}}}},
                {{"type": "transl-tracklisting", "direction": "backward", "release": {{"id": "dddd3333-3333-4333-8333-333333333333", "title": "P3"}}}},
                {{"type": "transl-tracklisting", "direction": "backward", "release": {{"id": "{official_id}", "title": "ルミナス"}}}}
            ]"#
        ))
        .unwrap();
        let ev_capped = make_evidence(
            vec![cand(pseudo_id, "Luminous", None)],
            vec![capped_pseudo, official],
        );
        let got = suggest(
            &ev_capped,
            None,
            pseudo_id,
            false,
            Some(romanize::Options::default()),
            &split,
            &noop,
        )
        .unwrap();
        assert_eq!(got.release.as_ref().unwrap().id, pseudo_id);

        // 5. Solo Pseudo-Release with no links or alternatives stays as-is.
        let ev_solo = make_evidence(
            vec![cand(pseudo_id, "Luminous", None)],
            vec![unlinked_pseudo],
        );
        let got = suggest(
            &ev_solo,
            None,
            pseudo_id,
            false,
            Some(romanize::Options::default()),
            &split,
            &noop,
        )
        .unwrap();
        assert_eq!(got.release.as_ref().unwrap().id, pseudo_id);
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn sparse_single_track_acoustid_hit_is_not_trusted_or_auto_selected() {
        let split = Splitter::new(";", &[]);
        // 11-track compilation ("Athenarium"): track 4 ("YUC'e") matches an
        // unrelated 11-track solo album ("Future Cαke"), track 8 matches a VA
        // compilation, and the other 9 tracks have no linked MB recordings.
        let mut results: Vec<Vec<AcoustResult>> = (0..11).map(|_| Vec::new()).collect();
        results[3] = serde_json::from_str(
            r#"[{"id": "a4", "score": 0.99, "recordings": [{"id": "rec-yuce",
                "artists": [{"name": "YUC'e"}],
                "releases": [{"id": "future-cake", "title": "Future Cαke", "track_count": 11}]}]}]"#,
        )
        .unwrap();
        results[7] = serde_json::from_str(
            r#"[{"id": "a8", "score": 0.98, "recordings": [{"id": "rec-other",
                "artists": [{"name": "Someone"}],
                "releases": [{"id": "va-comp", "title": "Some VA", "track_count": 22}]}]}]"#,
        )
        .unwrap();
        let tracks: Vec<Local> = (1..=11)
            .map(|n| {
                let artist = if n == 4 { "YUC'e" } else { "Other Artist" };
                local(
                    n,
                    &[
                        ("album", "Athenarium"),
                        ("album_artist", "Silence Records × NIZI-RINGO"),
                        ("artist", artist),
                        ("track_number", &n.to_string()),
                    ],
                )
            })
            .collect();

        let (candidates, trusted) = audio_candidates(&tracks, &results, &split);
        assert!(!trusted, "1 of 11 tracks must not be trusted");
        assert_eq!(candidates[0].id, "future-cake");
        assert_eq!(candidates[0].matched, 1);
        assert!(
            !should_auto_select(&tracks, Method::Acoustid, trusted, &candidates[0]),
            "unrelated 1-of-11 candidate must not be auto-selected"
        );

        // Even a 3-track album with only 1 matched track isn't trusted.
        let (c3, t3) =
            audio_candidates(&tracks[..3], &[results[3].clone(), vec![], vec![]], &split);
        assert_eq!(c3[0].id, "future-cake");
        assert!(!t3);

        // A 2-track single with 1 matched track (50%) IS trusted.
        let (_, t2) = audio_candidates(&tracks[..2], &[results[3].clone(), vec![]], &split);
        assert!(t2);

        // 2 distinct agreeing tracks on an 11-track album IS trusted.
        let mut two_hits = results.clone();
        two_hits[4] = serde_json::from_str(
            r#"[{"id": "a5", "score": 0.99, "recordings": [{"id": "rec-2",
                "artists": [{"name": "YUC'e"}],
                "releases": [{"id": "future-cake", "title": "Future Cαke", "track_count": 11}]}]}]"#,
        )
        .unwrap();
        let (c_two, t_two) = audio_candidates(&tracks, &two_hits, &split);
        assert_eq!(c_two[0].id, "future-cake");
        assert!(t_two);

        // Corroboration via tag method, album title, or mb_release_id allows auto-select.
        assert!(should_auto_select(
            &tracks,
            Method::Tags,
            false,
            &candidates[0]
        ));
        let titled = vec![local(1, &[("album", "Future Cαke")]); 11];
        assert!(should_auto_select(
            &titled,
            Method::Acoustid,
            false,
            &candidates[0]
        ));
        let mb_tagged = vec![local(1, &[("mb_release_id", "future-cake")]); 11];
        assert!(should_auto_select(
            &mb_tagged,
            Method::Acoustid,
            false,
            &candidates[0]
        ));

        // Evidence::unmatched keeps candidates and unmatched_note, while manual
        // suggest() drops unmatched_note.
        let ev = Evidence {
            tracks: tracks.clone(),
            candidates: candidates.clone(),
            auto_release: None,
            unmatched_note: Some("Pick a release above if one is the right album.".into()),
            method: Method::Acoustid,
            fingerprinted: 11,
            recognized: 2,
            notes: Vec::new(),
            fresh: false,
            saved: None,
            releases: Mutex::new(HashMap::from([(
                "future-cake".into(),
                mb::Answer {
                    value: Arc::new(release()),
                    saved: None,
                },
            )])),
        };
        assert_eq!(ev.auto_release(), None);
        let unmatched = ev.unmatched();
        assert!(unmatched.release.is_none());
        assert_eq!(unmatched.candidates.len(), 2);
        assert!(unmatched.notes.iter().any(|n| n.contains("Pick a release")));
        let manual = suggest(&ev, None, "future-cake", true, None, &split, &|_| {}).unwrap();
        assert!(manual.release.is_some());
        assert!(!manual.notes.iter().any(|n| n.contains("Pick a release")));
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn map_tracks_skips_position_pairing_when_unaligned_or_uncorroborated() {
        let four_track: Release = serde_json::from_str(
            r#"{
                "id": "rel-4",
                "title": "Future Cαke",
                "artist-credit": [{"name": "YUC'e", "artist": {"id": "y"}}],
                "media": [{
                    "position": 1,
                    "track-count": 4,
                    "tracks": [
                        {"id": "t1", "position": 1, "title": "Song A", "recording": {"id": "r1"}},
                        {"id": "t2", "position": 2, "title": "Song B", "recording": {"id": "r2"}},
                        {"id": "t3", "position": 3, "title": "Song C", "recording": {"id": "r3"}},
                        {"id": "t4", "position": 4, "title": "戦国HOP", "recording": {"id": "r4"}}
                    ]
                }]
            }"#,
        )
        .unwrap();

        // 1. Position contradiction: local track 2 matches release track 4 by
        // AcoustID -> no blind Via::Position pairing for tracks 1, 3, 4.
        let mut contradicted = vec![
            local(
                1,
                &[
                    ("album", "Athenarium"),
                    ("title", "YouMe"),
                    ("track_number", "1"),
                ],
            ),
            local(
                2,
                &[
                    ("album", "Athenarium"),
                    ("title", "戦国HOP"),
                    ("track_number", "2"),
                ],
            ),
            local(
                3,
                &[
                    ("album", "Athenarium"),
                    ("title", "Song C"),
                    ("track_number", "3"),
                ],
            ),
            local(
                4,
                &[
                    ("album", "Athenarium"),
                    ("title", "Hare"),
                    ("track_number", "4"),
                ],
            ),
        ];
        contradicted[1]
            .recordings
            .push(("r4".into(), "a2".into(), 0.99));
        let mapped = map_tracks(&contradicted, &four_track, None, false);
        assert_eq!(mapped[0], None);
        assert_eq!(mapped[1], Some((0, 3, Via::Acoustid)));
        // Exact title match still works via Via::Title, never Via::Position.
        assert_eq!(mapped[2], Some((0, 2, Via::Title)));
        assert_eq!(mapped[3], None);
        // Even when vouched (e.g. manual pick), an unaligned hit never pairs by position.
        let mapped_vouched = map_tracks(&contradicted, &four_track, None, true);
        assert_eq!(mapped_vouched[0], None);
        assert_eq!(mapped_vouched[1], Some((0, 3, Via::Acoustid)));
        assert_eq!(mapped_vouched[2], Some((0, 2, Via::Title)));
        assert_eq!(mapped_vouched[3], None);

        // 2. Same position (local track 4 -> release track 4), but lone 1-of-4
        // hit with unrelated album title and no other matching track titles ->
        // still no blind Via::Position pairing when unvouched.
        let mut uncorroborated = vec![
            local(
                1,
                &[
                    ("album", "Athenarium"),
                    ("title", "YouMe"),
                    ("track_number", "1"),
                ],
            ),
            local(
                2,
                &[
                    ("album", "Athenarium"),
                    ("title", "-Yashiro-"),
                    ("track_number", "2"),
                ],
            ),
            local(
                3,
                &[
                    ("album", "Athenarium"),
                    ("title", "羽衣乃舞"),
                    ("track_number", "3"),
                ],
            ),
            local(
                4,
                &[
                    ("album", "Athenarium"),
                    ("title", "戦国HOP"),
                    ("track_number", "4"),
                ],
            ),
        ];
        uncorroborated[3]
            .recordings
            .push(("r4".into(), "a4".into(), 0.99));
        let mapped = map_tracks(&uncorroborated, &four_track, None, false);
        assert_eq!(mapped[0], None);
        assert_eq!(mapped[1], None);
        assert_eq!(mapped[2], None);
        assert_eq!(mapped[3], Some((0, 3, Via::Acoustid)));

        // 2b. When vouched (manual pick or barcode/ISRC/tag match) with an
        // aligned lone hit, remaining tracks DO pair by position.
        let mapped = map_tracks(&uncorroborated, &four_track, None, true);
        assert_eq!(mapped[0], Some((0, 0, Via::Position)));
        assert_eq!(mapped[1], Some((0, 1, Via::Position)));
        assert_eq!(mapped[2], Some((0, 2, Via::Position)));
        assert_eq!(mapped[3], Some((0, 3, Via::Acoustid)));

        // 3. Same lone aligned hit WITH matching album title -> Via::Position works.
        let mut same_album = uncorroborated.clone();
        for t in &mut same_album {
            t.values.insert("album".into(), "Future Cαke".into());
        }
        let mapped = map_tracks(&same_album, &four_track, None, false);
        assert_eq!(mapped[0], Some((0, 0, Via::Position)));
        assert_eq!(mapped[1], Some((0, 1, Via::Position)));
        assert_eq!(mapped[2], Some((0, 2, Via::Position)));
        assert_eq!(mapped[3], Some((0, 3, Via::Acoustid)));

        // 4. Two aligned AcoustID hits -> corroborated, so remaining tracks pair by position.
        let mut two_aligned = uncorroborated.clone();
        two_aligned[0]
            .recordings
            .push(("r1".into(), "a1".into(), 0.99));
        let mapped = map_tracks(&two_aligned, &four_track, None, false);
        assert_eq!(mapped[0], Some((0, 0, Via::Acoustid)));
        assert_eq!(mapped[1], Some((0, 1, Via::Position)));
        assert_eq!(mapped[2], Some((0, 2, Via::Position)));
        assert_eq!(mapped[3], Some((0, 3, Via::Acoustid)));

        // 5. Two aligned hits plus one reprise/silence collision (2 aligned > 1
        // misaligned) still allows position pairing for the remaining track.
        let mut with_reprise_free = two_aligned.clone();
        with_reprise_free[1]
            .recordings
            .push(("r3".into(), "a2".into(), 0.99));
        with_reprise_free[2]
            .values
            .insert("track_number".into(), "2".into());
        with_reprise_free[2].track = Some(2);
        let mapped = map_tracks(&with_reprise_free, &four_track, None, false);
        assert_eq!(mapped[0], Some((0, 0, Via::Acoustid)));
        assert_eq!(mapped[1], Some((0, 2, Via::Acoustid)));
        assert_eq!(mapped[2], Some((0, 1, Via::Position)));
        assert_eq!(mapped[3], Some((0, 3, Via::Acoustid)));

        // 6. Multi-disc alignment check: disc mismatch disables position pairing,
        // while matching disc+track keeps it.
        let multi: Release = serde_json::from_str(
            r#"{
                "id": "rel-multi",
                "title": "Two Discs",
                "media": [
                    {"position": 1, "track-count": 2, "tracks": [
                        {"id": "d1t1", "position": 1, "title": "D1T1", "recording": {"id": "r1"}},
                        {"id": "d1t2", "position": 2, "title": "D1T2", "recording": {"id": "r2"}}
                    ]},
                    {"position": 2, "track-count": 2, "tracks": [
                        {"id": "d2t1", "position": 1, "title": "D2T1", "recording": {"id": "r3"}},
                        {"id": "d2t2", "position": 2, "title": "D2T2", "recording": {"id": "r4"}}
                    ]}
                ]
            }"#,
        )
        .unwrap();
        let make_multi = |hit_recording: &str| {
            let mut ts = vec![
                local(1, &[("disc_number", "1"), ("track_number", "1")]),
                local(2, &[("disc_number", "1"), ("track_number", "2")]),
                local(3, &[("disc_number", "2"), ("track_number", "1")]),
                local(4, &[("disc_number", "2"), ("track_number", "2")]),
            ];
            ts[0]
                .recordings
                .push((hit_recording.into(), "a1".into(), 0.99));
            ts
        };
        // Disc 1 track 1 matches disc 2 track 1 -> disc mismatch -> no position pairing.
        let wrong_disc = map_tracks(&make_multi("r3"), &multi, None, true);
        assert_eq!(wrong_disc[0], Some((1, 0, Via::Acoustid)));
        assert_eq!(wrong_disc[1], None);
        assert_eq!(wrong_disc[2], None);
        assert_eq!(wrong_disc[3], None);
        // Disc 1 track 1 matches disc 1 track 1 -> aligned + vouched -> rest pair by position.
        let right_disc = map_tracks(&make_multi("r1"), &multi, None, true);
        assert_eq!(right_disc[0], Some((0, 0, Via::Acoustid)));
        assert_eq!(right_disc[1], Some((0, 1, Via::Position)));
        assert_eq!(right_disc[2], Some((1, 0, Via::Position)));
        assert_eq!(right_disc[3], Some((1, 1, Via::Position)));

        // 7. Manual suggest(..., chosen = true) on a lone aligned hit with
        // mismatched titles vouches for the release so remaining tracks pair by position.
        let ev_manual = Evidence {
            tracks: uncorroborated.clone(),
            candidates: vec![Candidate {
                id: "rel-4".into(),
                title: "Future Cαke".into(),
                artist: Some("YUC'e".into()),
                date: None,
                country: None,
                format: None,
                track_count: Some(4),
                matched: 1,
            }],
            auto_release: None,
            unmatched_note: None,
            method: Method::Acoustid,
            fingerprinted: 4,
            recognized: 1,
            notes: Vec::new(),
            fresh: false,
            saved: None,
            releases: Mutex::new(HashMap::from([(
                "rel-4".into(),
                mb::Answer {
                    value: Arc::new(four_track.clone()),
                    saved: None,
                },
            )])),
        };
        let manual = suggest(
            &ev_manual,
            None,
            "rel-4",
            true,
            None,
            &Splitter::default(),
            &|_| {},
        )
        .unwrap();
        assert_eq!(manual.tracks[0].via, Some(Via::Position));
        assert_eq!(manual.tracks[1].via, Some(Via::Position));
        assert_eq!(manual.tracks[2].via, Some(Via::Position));
        assert_eq!(manual.tracks[3].via, Some(Via::Acoustid));

        // 8. build_unmatched_note reports the max matched count across ALL
        // candidates (not just candidates[0]) and handles empty `searched`.
        let cands = vec![
            Candidate {
                id: "top-1".into(),
                title: "Same Len".into(),
                artist: None,
                date: None,
                country: None,
                format: None,
                track_count: Some(11),
                matched: 1,
            },
            Candidate {
                id: "second-2".into(),
                title: "Bigger Comp".into(),
                artist: None,
                date: None,
                country: None,
                format: None,
                track_count: Some(22),
                matched: 2,
            },
        ];
        let note_searched = build_unmatched_note(&cands, 11, &["title and artist"]);
        assert!(
            note_searched.contains("at most 2 of 11 tracks")
                && note_searched.contains("title and artist returned no results"),
            "note={note_searched}"
        );
        let note_empty = build_unmatched_note(&cands[..1], 11, &[]);
        assert!(
            note_empty.contains("at most 1 of 11 tracks")
                && note_empty.contains("no title, barcode, or ISRCs"),
            "note={note_empty}"
        );
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn other_artist_flags_compilation_when_most_tracks_disagree() {
        let solo: Release = serde_json::from_str(
            r#"{
                "id": "rel-solo",
                "title": "Future Cαke",
                "artist-credit": [{"name": "YUC'e", "artist": {"id": "y"}}],
                "media": [{
                    "position": 1,
                    "track-count": 4,
                    "tracks": [
                        {"id": "t1", "position": 1, "title": "A", "artist-credit": [{"name": "YUC'e", "artist": {"id": "y"}}]},
                        {"id": "t2", "position": 2, "title": "B", "artist-credit": [{"name": "YUC'e", "artist": {"id": "y"}}]},
                        {"id": "t3", "position": 3, "title": "C", "artist-credit": [{"name": "YUC'e", "artist": {"id": "y"}}]},
                        {"id": "t4", "position": 4, "title": "D", "artist-credit": [{"name": "YUC'e", "artist": {"id": "y"}}]}
                    ]
                }]
            }"#,
        )
        .unwrap();
        let split = Splitter::new(";", &[]);
        let mapped = vec![
            Some((0, 0, Via::Position)),
            Some((0, 1, Via::Position)),
            Some((0, 2, Via::Position)),
            Some((0, 3, Via::Acoustid)),
        ];
        // 1 track agrees ("YUC'e"), 3 tracks disagree -> flagged.
        let tracks = vec![
            local(
                1,
                &[
                    ("album_artist", "Silence Records"),
                    ("artist", "enzo underworld"),
                ],
            ),
            local(
                2,
                &[("album_artist", "Silence Records"), ("artist", "banshi")],
            ),
            local(
                3,
                &[("album_artist", "Silence Records"), ("artist", "Tanchiky")],
            ),
            local(
                4,
                &[("album_artist", "Silence Records"), ("artist", "YUC'e")],
            ),
        ];
        assert_eq!(
            other_artist(&tracks, &solo, &None, &mapped, &split).as_deref(),
            Some("YUC'e")
        );

        // Half agreeing (2 of 4) is not flagged.
        let mut half = tracks.clone();
        half[0].values.insert("artist".into(), "YUC'e".into());
        assert_eq!(other_artist(&half, &solo, &None, &mapped, &split), None);
    }

    // Bugs caught: 0, False positives: 1
    #[test]
    fn auto_pick_replaces_withdrawn_and_other_non_official_releases() {
        let withdrawn_id = "53b4035a-d519-4644-a97b-28c5f6da94bb";
        let bootleg_id = "11111111-1111-4111-8111-111111111111";
        let official_id = "69558e9d-4c27-4e3a-9114-3e9c09bf9c03";
        let make_rel = |id: &str,
                        status: &str,
                        country: &str,
                        cat: &str,
                        title: &str,
                        t2: &str|
         -> Release {
            serde_json::from_str(&format!(
                    r#"{{
                    "id": "{id}",
                    "title": "{title}",
                    "status": "{status}",
                    "date": "2014-05-28",
                    "country": "{country}",
                    "artist-credit": [{{"name": "Petit Rabbit's", "artist": {{"id": "pr", "sort-name": "Petit Rabbit's"}}}}],
                    "label-info": [{{"catalog-number": "{cat}", "label": {{"name": "NBCUniversal"}}}}],
                    "media": [{{"position": 1, "format": "CD", "track-count": 2, "tracks": [
                        {{"id": "{id}-t1", "position": 1, "title": "Daydream café", "recording": {{"id": "rec-1"}}}},
                        {{"id": "{id}-t2", "position": 2, "title": "{t2}", "recording": {{"id": "rec-2"}}}}
                    ]}}]
                }}"#
                ))
                .unwrap()
        };
        let mut withdrawn = make_rel(
            withdrawn_id,
            "Withdrawn",
            "XW",
            "GNCA-0330",
            "ご注文はうさぎですか?",
            "Nichijou Decoration",
        );
        // Mark script=Latn with a Latin track title so the test verifies the
        // replaced-pseudo tracklist fallback does NOT reuse a Withdrawn release.
        withdrawn.text = Some(mb::TextRepresentation {
            language: Some("jpn".into()),
            script: Some("Latn".into()),
        });
        let bootleg = make_rel(
            bootleg_id,
            "Bootleg",
            "XW",
            "BOOT-01",
            "ご注文はうさぎですか?",
            "日常デコレーション",
        );
        let official = make_rel(
            official_id,
            "Official",
            "JP",
            "GNCA-0331",
            "ご注文はうさぎですか?",
            "日常デコレーション",
        );

        let make_ev =
            |candidates: Vec<Candidate>, stored: Vec<Release>, tagged_id: Option<&str>| {
                let mut releases = HashMap::new();
                for r in stored {
                    releases.insert(
                        r.id.clone(),
                        mb::Answer {
                            value: Arc::new(r),
                            saved: None,
                        },
                    );
                }
                let mut t1 = local(1, &[("album", "Daydream café"), ("track_number", "1")]);
                t1.recordings.push(("rec-1".into(), "a1".into(), 1.0));
                let mut t2 = local(2, &[("album", "Daydream café"), ("track_number", "2")]);
                t2.recordings.push(("rec-2".into(), "a2".into(), 1.0));
                if let Some(id) = tagged_id {
                    t1.values.insert("mb_release_id".into(), id.into());
                    t2.values.insert("mb_release_id".into(), id.into());
                }
                let auto_release = candidates.first().map(|c| c.id.clone());
                Evidence {
                    tracks: vec![t1, t2],
                    candidates,
                    auto_release,
                    unmatched_note: None,
                    method: Method::Acoustid,
                    fingerprinted: 2,
                    recognized: 2,
                    notes: Vec::new(),
                    fresh: false,
                    saved: None,
                    releases: Mutex::new(releases),
                }
            };
        let cand = |id: &str, country: &str| Candidate {
            id: id.into(),
            title: "ご注文はうさぎですか?".into(),
            artist: Some("Petit Rabbit's".into()),
            date: Some("2014-05-28".into()),
            country: Some(country.into()),
            format: Some("CD".into()),
            track_count: Some(2),
            matched: 2,
        };
        let split = Splitter::default();
        let noop = |_: Step| {};

        // 1. Withdrawn top pick skips Bootleg candidate and switches to Official,
        // promoting Official to candidates[0] with an explanatory note.
        let ev = make_ev(
            vec![
                cand(withdrawn_id, "XW"),
                cand(bootleg_id, "XW"),
                cand(official_id, "JP"),
            ],
            vec![withdrawn.clone(), bootleg.clone(), official.clone()],
            None,
        );
        let got = suggest(
            &ev,
            None,
            withdrawn_id,
            false,
            Some(romanize::Options::default()),
            &split,
            &noop,
        )
        .unwrap();
        assert_eq!(got.release.as_ref().unwrap().id, official_id);
        assert_eq!(got.candidates[0].id, official_id);
        assert!(
            got.notes.iter().any(|n| n.contains("marked withdrawn")),
            "notes={:?}",
            got.notes
        );
        assert_eq!(
            find(&got.tracks[0], "catalog_number").unwrap().value,
            "GNCA-0331"
        );
        // Withdrawn release is never reused via the replaced-pseudo tracklist fallback.
        assert!(
            got.romanization
                .as_ref()
                .and_then(|r| r.tracklist.as_ref())
                .is_none()
        );

        // 2. Manual selection (chosen=true) respects picking the Withdrawn release.
        let manual = suggest(&ev, None, withdrawn_id, true, None, &split, &noop).unwrap();
        assert_eq!(manual.release.as_ref().unwrap().id, withdrawn_id);
        assert!(manual.notes.is_empty());

        // 3. Existing mb_release_id tag keeps the Withdrawn release.
        let ev_tagged = make_ev(
            vec![cand(withdrawn_id, "XW"), cand(official_id, "JP")],
            vec![withdrawn.clone(), official.clone()],
            Some(withdrawn_id),
        );
        let kept = suggest(&ev_tagged, None, withdrawn_id, false, None, &split, &noop).unwrap();
        assert_eq!(kept.release.as_ref().unwrap().id, withdrawn_id);

        // 4. Solo Withdrawn release with no Official alternative stays as-is.
        let ev_solo = make_ev(vec![cand(withdrawn_id, "XW")], vec![withdrawn], None);
        let solo = suggest(&ev_solo, None, withdrawn_id, false, None, &split, &noop).unwrap();
        assert_eq!(solo.release.as_ref().unwrap().id, withdrawn_id);

        // 5. Promotion, Cancelled, Expunged, and Bootleg also redirect to Official,
        // including when the Official replacement candidate is undated.
        for status in ["Promotion", "Cancelled", "Expunged", "Bootleg"] {
            let bad = make_rel(
                bootleg_id,
                status,
                "XW",
                "BAD-1",
                "ご注文はうさぎですか?",
                "日常デコレーション",
            );
            let mut undated_official_cand = cand(official_id, "JP");
            undated_official_cand.date = None;
            let ev_bad = make_ev(
                vec![cand(bootleg_id, "XW"), undated_official_cand],
                vec![bad, official.clone()],
                None,
            );
            let res = suggest(&ev_bad, None, bootleg_id, false, None, &split, &noop).unwrap();
            assert_eq!(res.release.as_ref().unwrap().id, official_id);
        }
    }

    // Bugs caught: 0, False positives: 1
    #[test]
    fn map_tracks_resolves_acoustid_recording_collisions_without_stealing() {
        let two_disc: Release = serde_json::from_str(
            r#"{
                "id": "rel-2cd",
                "title": "やっぱり雨は降るんだね",
                "status": "Official",
                "artist-credit": [{"name": "ツユ", "artist": {"id": "tuyu"}}],
                "media": [
                    {"position": 1, "format": "CD", "track-count": 3, "tracks": [
                        {"id": "d1t1", "position": 1, "title": "やっぱり雨は降るんだね", "recording": {"id": "rec-1"}},
                        {"id": "d1t2", "position": 2, "title": "夏浅し", "recording": {"id": "rec-2"}},
                        {"id": "d1t3", "position": 3, "title": "風薫る空の下", "recording": {"id": "rec-3"}}
                    ]},
                    {"position": 2, "format": "CD", "track-count": 1, "tracks": [
                        {"id": "d2t1", "position": 1, "title": "やっぱり雨は降るんだね acoustic arrange ver.", "recording": {"id": "rec-ac1"}}
                    ]}
                ]
            }"#,
        )
        .unwrap();
        let one_disc: Release = serde_json::from_str(
            r#"{
                "id": "rel-1cd",
                "title": "やっぱり雨は降るんだね",
                "status": "Official",
                "artist-credit": [{"name": "ツユ", "artist": {"id": "tuyu"}}],
                "media": [
                    {"position": 1, "format": "CD", "track-count": 3, "tracks": [
                        {"id": "d1t1", "position": 1, "title": "やっぱり雨は降るんだね", "recording": {"id": "rec-1"}},
                        {"id": "d1t2", "position": 2, "title": "夏浅し", "recording": {"id": "rec-2"}},
                        {"id": "d1t3", "position": 3, "title": "風薫る空の下", "recording": {"id": "rec-3"}}
                    ]}
                ]
            }"#,
        )
        .unwrap();

        // Bonus acoustic track sorts first alphabetically with track_number=1 and no disc_number,
        // and AcoustID returns both its true recording (rec-ac1) and a colliding recording (rec-3).
        let mut ac1 = local(
            1,
            &[
                ("track_number", "1"),
                ("title", "やっぱり雨は降るんだね Acoustic arrange ver."),
            ],
        );
        ac1.recordings
            .push(("rec-ac1".into(), "aid-ac1".into(), 1.0));
        ac1.recordings.push(("rec-3".into(), "aid-ac1".into(), 1.0));
        let mut t1 = local(
            2,
            &[("track_number", "1"), ("title", "やっぱり雨は降るんだね")],
        );
        t1.recordings.push(("rec-1".into(), "aid-1".into(), 1.0));
        let mut t2 = local(3, &[("track_number", "2"), ("title", "夏浅し")]);
        t2.recordings.push(("rec-2".into(), "aid-2".into(), 1.0));
        let mut t3 = local(4, &[("track_number", "3"), ("title", "風薫る空の下")]);
        t3.recordings.push(("rec-3".into(), "aid-3".into(), 1.0));

        let tracks = [ac1, t1, t2, t3];

        // 1. On the 2-disc release, ac1 must take d2t1 and t3 must keep d1t3.
        let paired_2cd = map_tracks(&tracks, &two_disc, None, true);
        assert_eq!(paired_2cd[0], Some((1, 0, Via::Acoustid)));
        assert_eq!(paired_2cd[1], Some((0, 0, Via::Acoustid)));
        assert_eq!(paired_2cd[2], Some((0, 1, Via::Acoustid)));
        assert_eq!(paired_2cd[3], Some((0, 2, Via::Acoustid)));

        // 2. On the 1-disc release, t3 still keeps d1t3 and ac1 stays unpaired.
        let paired_1cd = map_tracks(&tracks, &one_disc, None, true);
        assert_eq!(paired_1cd[0], None);
        assert_eq!(paired_1cd[1], Some((0, 0, Via::Acoustid)));
        assert_eq!(paired_1cd[2], Some((0, 1, Via::Acoustid)));
        assert_eq!(paired_1cd[3], Some((0, 2, Via::Acoustid)));

        // 3. Untagged tracks: unambiguous track 1 gets slot 0 before ambiguous track 0.
        let mut ambig = local(10, &[]);
        ambig.recordings.push(("rec-1".into(), "a".into(), 1.0));
        ambig.recordings.push(("rec-2".into(), "a".into(), 1.0));
        let mut exact = local(11, &[]);
        exact.recordings.push(("rec-1".into(), "b".into(), 1.0));
        let paired_untagged = map_tracks(&[ambig, exact], &one_disc, None, true);
        assert_eq!(paired_untagged[0], Some((0, 1, Via::Acoustid)));
        assert_eq!(paired_untagged[1], Some((0, 0, Via::Acoustid)));

        // 4. Score tie-break: a single track with a stronger hit takes its stronger slot,
        // while two untagged tracks hitting the same two slots keep album order despite
        // slightly different raw fingerprint scores.
        let mut weighted = local(12, &[]);
        weighted.recordings.push(("rec-1".into(), "w1".into(), 0.7));
        weighted
            .recordings
            .push(("rec-2".into(), "w2".into(), 0.98));
        let paired_weighted = map_tracks(&[weighted], &one_disc, None, true);
        assert_eq!(paired_weighted[0], Some((0, 1, Via::Acoustid)));

        let mut sim_a = local(13, &[]);
        sim_a.recordings.push(("rec-1".into(), "sa".into(), 0.95));
        sim_a.recordings.push(("rec-2".into(), "sa".into(), 0.95));
        let mut sim_b = local(14, &[]);
        sim_b.recordings.push(("rec-1".into(), "sb".into(), 0.99));
        sim_b.recordings.push(("rec-2".into(), "sb".into(), 0.99));
        let paired_similar = map_tracks(&[sim_a, sim_b], &one_disc, None, true);
        assert_eq!(paired_similar[0], Some((0, 0, Via::Acoustid)));
        assert_eq!(paired_similar[1], Some((0, 1, Via::Acoustid)));

        // 5. ISRC collision: a better-fitting local track keeps the shared ISRC slot.
        let isrc_release: Release = serde_json::from_str(
            r#"{
                "id": "rel-isrc",
                "title": "Album",
                "status": "Official",
                "artist-credit": [{"name": "TUYU", "artist": {"id": "tuyu"}}],
                "media": [{
                    "position": 1, "format": "CD", "track-count": 2, "tracks": [
                        {"id": "t1", "position": 1, "title": "First", "recording": {"id": "r1", "isrcs": ["JPXX00000001"]}},
                        {"id": "t2", "position": 2, "title": "Second", "recording": {"id": "r2", "isrcs": ["JPXX00000002"]}}
                    ]
                }]
            }"#,
        )
        .unwrap();
        let wrong_isrc = local(
            20,
            &[
                ("track_number", "1"),
                ("title", "Bonus"),
                ("isrc", "JPXX00000002"),
            ],
        );
        let right_isrc = local(
            21,
            &[
                ("track_number", "2"),
                ("title", "Second"),
                ("isrc", "JPXX00000002"),
            ],
        );
        let paired_isrc = map_tracks(&[wrong_isrc, right_isrc], &isrc_release, None, true);
        assert_eq!(paired_isrc[0], Some((0, 0, Via::Position)));
        assert_eq!(paired_isrc[1], Some((0, 1, Via::Isrc)));
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn audio_candidates_deduplicates_colliding_slots_and_keeps_reprises() {
        let hit = |score: f64, recs: serde_json::Value| -> Vec<AcoustResult> {
            serde_json::from_value(serde_json::json!([{
                "id": "aid",
                "score": score,
                "recordings": recs,
            }]))
            .unwrap()
        };
        let rel_1cd = |pos: u32| {
            serde_json::json!({
                "id": "rel-2track",
                "title": "Album",
                "track_count": 2,
                "mediums": [{"position": 1, "format": "CD", "tracks": [{"position": pos}]}]
            })
        };
        let rel_2cd = |disc: u32, pos: u32| {
            serde_json::json!({
                "id": "rel-3track",
                "title": "Album",
                "track_count": 3,
                "mediums": [{"position": disc, "format": "CD", "tracks": [{"position": pos}]}]
            })
        };

        // Track 0 (bonus acoustic) hits rel-3track d2t1 AND collides with Track 2 on rel-2track d1t2.
        let r0 = hit(
            1.0,
            serde_json::json!([
                {"id": "rec-ac1", "artists": [{"name": "TUYU"}], "releases": [rel_2cd(2, 1)]},
                {"id": "rec-2", "artists": [{"name": "TUYU"}], "releases": [rel_1cd(2), rel_2cd(1, 2)]}
            ]),
        );
        let r1 = hit(
            1.0,
            serde_json::json!([
                {"id": "rec-1", "artists": [{"name": "TUYU"}], "releases": [rel_1cd(1), rel_2cd(1, 1)]}
            ]),
        );
        let r2 = hit(
            1.0,
            serde_json::json!([
                {"id": "rec-2", "artists": [{"name": "TUYU"}], "releases": [rel_1cd(2), rel_2cd(1, 2)]}
            ]),
        );
        let tracks = [
            local(1, &[("artist", "TUYU"), ("album", "Album")]),
            local(2, &[("artist", "TUYU"), ("album", "Album")]),
            local(3, &[("artist", "TUYU"), ("album", "Album")]),
        ];
        let (cands, trusted) = audio_candidates(&tracks, &[r0, r1, r2], &Splitter::default());
        assert!(trusted);
        assert_eq!(cands[0].id, "rel-3track");
        assert_eq!(cands[0].matched, 3);
        let two_track = cands.iter().find(|c| c.id == "rel-2track").unwrap();
        // Must count at most 2 distinct matched slots on a 2-track release, never 3.
        assert_eq!(two_track.matched, 2);

        // Reprise: one recording appearing at two distinct track positions counts both.
        let reprise_hit = hit(
            1.0,
            serde_json::json!([{
                "id": "rec-reprise",
                "artists": [{"name": "TUYU"}],
                "releases": [{
                    "id": "rel-reprise",
                    "title": "Album",
                    "track_count": 2,
                    "mediums": [{"position": 1, "format": "CD", "tracks": [{"position": 1}, {"position": 2}]}]
                }]
            }]),
        );
        let (rep_cands, rep_trusted) = audio_candidates(
            &tracks[..2],
            &[reprise_hit.clone(), reprise_hit],
            &Splitter::default(),
        );
        assert!(rep_trusted);
        assert_eq!(rep_cands[0].matched, 2);
    }
}
