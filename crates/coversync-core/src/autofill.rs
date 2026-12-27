//! Filling empty tags with values that can safely be assumed, at import time.
//!
//! Only empty tags are filled; nothing a file already has is changed. Each
//! group of rules can be turned off in Inbox setup.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;

use serde::{Deserialize, Serialize};

use crate::rules;
use crate::scan::disc_folder_number;

pub const VARIOUS_ARTISTS: &str = "Various Artists";

/// Which assumptions to make. Folder-name guesses are off by default because
/// folders are often named "Artist - Album" or similar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Autofill {
    /// Artist and album artist from each other: the album artist is
    /// "Various Artists" when the tracks' artists differ.
    pub artists_from_each_other: bool,
    /// Album-wide tags some tracks have, copied to the rest when they agree.
    pub album_tags_from_tracks: bool,
    /// Track 1 of 1 and disc 1 of 1, disc numbers from `CD1` / `Disc 2`
    /// folders, and the totals.
    pub numbers_and_totals: bool,
    /// Track (and disc) number from a leading number in the file name, and
    /// the title from the rest.
    pub number_and_title_from_file_name: bool,
    /// Album from the album folder's name, and the year from a "(2003)" or
    /// "[2003]" in it.
    pub album_and_year_from_folder: bool,
}

impl Default for Autofill {
    fn default() -> Self {
        Self {
            artists_from_each_other: true,
            album_tags_from_tracks: true,
            numbers_and_totals: true,
            number_and_title_from_file_name: true,
            album_and_year_from_folder: false,
        }
    }
}

/// One track as autofill sees it.
#[derive(Debug, Clone)]
pub struct TrackInfo {
    /// File name without its extension.
    pub stem: String,
    /// Name of the folder the file is in (a `CD1` folder for multi-disc albums).
    pub folder: String,
    /// Non-empty tag values by catalog or custom tag kind.
    pub values: HashMap<String, String>,
    /// Kinds the file has a value for that can't be read: not empty, so not filled.
    pub unreadable: Vec<&'static str>,
}

/// Leading `03`, `03.`, `03 -` or disc-track `1-03` / `2.05` in a file name,
/// and what's left as a title.
fn parse_stem(stem: &str) -> (Option<u32>, Option<u32>, &str) {
    // Disc-track first, then a track; each ends the name or a separator.
    static NUMBERS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:([0-9]{1,2})[-.]([0-9]{1,3})|([0-9]{1,3}))(?:[ ._-]|$)").unwrap()
    });
    // Some rippers prefix names with "#" ("# 01. Title", "# Title").
    let s = stem.trim().trim_start_matches('#').trim_start();
    let Some(c) = NUMBERS.captures(s) else {
        return (None, None, s);
    };
    let n = |i| c.get(i).and_then(|m| m.as_str().parse().ok());
    let title = s[c[0].len()..]
        .trim_start_matches([' ', '-', '.', '_'])
        .trim();
    match c.get(3) {
        Some(_) => (None, n(3), title),
        None => (n(1), n(2), title),
    }
}

/// "3/12" -> 3.
fn number(v: &str) -> Option<u32> {
    v.split('/').next()?.trim().parse().ok()
}

/// A 19xx/20xx year in parentheses or brackets.
fn folder_year(name: &str) -> Option<String> {
    static YEAR: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[(\[]((?:19|20)[0-9]{2})[)\]]").unwrap());
    Some(YEAR.captures(name)?[1].to_string())
}

struct Filler<'a> {
    tracks: &'a mut [TrackInfo],
    filled: Vec<Vec<&'static str>>,
}

impl Filler<'_> {
    fn has(&self, i: usize, kind: &str) -> bool {
        self.tracks[i].values.contains_key(kind)
    }

    fn get(&self, i: usize, kind: &str) -> Option<&str> {
        self.tracks[i].values.get(kind).map(String::as_str)
    }

    /// Whether the file has a value for `kind`, one that can't be read included.
    fn tagged(&self, i: usize, kind: &str) -> bool {
        self.has(i, kind) || self.tracks[i].unreadable.contains(&kind)
    }

    /// Set `kind` on track `i` if it's empty.
    fn set(&mut self, i: usize, kind: &'static str, value: impl Into<String>) {
        let value = value.into();
        if value.trim().is_empty() || self.tagged(i, kind) {
            return;
        }
        self.tracks[i]
            .values
            .insert(kind.to_string(), value.trim().to_string());
        self.filled[i].push(kind);
    }

    /// Set `kind` on every track where it's empty.
    fn set_all(&mut self, kind: &'static str, value: &str) {
        for i in 0..self.tracks.len() {
            self.set(i, kind, value);
        }
    }

    fn all(&self, kind: &str) -> bool {
        (0..self.tracks.len()).all(|i| self.has(i, kind))
    }

    fn none(&self, kind: &str) -> bool {
        (0..self.tracks.len()).all(|i| !self.tagged(i, kind))
    }

    /// The one value every track that has `kind` agrees on.
    fn agreed(&self, kind: &str) -> Option<String> {
        let values: HashSet<&str> = (0..self.tracks.len())
            .filter_map(|i| self.get(i, kind))
            .collect();
        (values.len() == 1).then(|| values.into_iter().next().unwrap().to_string())
    }
}

/// Fill empty tags across one album's tracks (`album_folder` is the album
/// directory's name). Returns, per track, the kinds that were filled.
pub fn fill(
    opts: &Autofill,
    album_folder: &str,
    tracks: &mut [TrackInfo],
) -> Vec<Vec<&'static str>> {
    let n = tracks.len();
    let mut f = Filler {
        tracks,
        filled: vec![Vec::new(); n],
    };

    if opts.number_and_title_from_file_name {
        for i in 0..n {
            let stem = f.tracks[i].stem.clone();
            let (disc, track, title) = parse_stem(&stem);
            if let Some(t) = track {
                f.set(i, "track_number", t.to_string());
            }
            if let Some(d) = disc {
                f.set(i, "disc_number", d.to_string());
            }
            f.set(i, "title", title);
        }
    }

    if opts.numbers_and_totals {
        // The only track is track 1.
        if n == 1 {
            f.set(0, "track_number", "1");
        }
        for i in 0..n {
            if let Some(d) = disc_folder_number(&f.tracks[i].folder) {
                f.set(i, "disc_number", d.to_string());
            }
        }
    }

    // Album-wide tags some tracks already agree on.
    if opts.album_tags_from_tracks {
        for &kind in rules::ALBUM_KINDS.iter().filter(|k| **k != "track_total") {
            if let Some(v) = f.agreed(kind) {
                f.set_all(kind, &v);
            }
        }
    }

    if opts.album_and_year_from_folder {
        if f.none("album") {
            f.set_all("album", album_folder);
        }
        if f.none("date")
            && let Some(year) = folder_year(album_folder)
        {
            f.set_all("date", &year);
        }
    }

    if opts.artists_from_each_other {
        if f.none("album_artist") && f.all("artist") {
            let artist = f.agreed("artist");
            f.set_all("album_artist", artist.as_deref().unwrap_or(VARIOUS_ARTISTS));
        }
        for i in 0..n {
            if let Some(a) = f.get(i, "album_artist").map(str::to_string) {
                f.set(i, "artist", a);
            }
        }
    }

    if opts.numbers_and_totals {
        // One disc: no disc numbers, and track numbers that don't repeat.
        if f.none("disc_number") {
            let numbers: HashSet<u32> = (0..n)
                .filter_map(|i| f.get(i, "track_number").and_then(number))
                .collect();
            if numbers.len() == n {
                f.set_all("disc_number", "1");
            }
        }

        // A disc numbered exactly 1..N has N tracks; the highest disc is the disc total.
        let disc_of = |f: &Filler, i: usize| f.get(i, "disc_number").and_then(number).unwrap_or(1);
        let discs: HashSet<u32> = (0..n).map(|i| disc_of(&f, i)).collect();
        for d in discs {
            let members: Vec<usize> = (0..n).filter(|i| disc_of(&f, *i) == d).collect();
            let mut nums: Vec<u32> = members
                .iter()
                .filter_map(|i| f.get(*i, "track_number").and_then(number))
                .collect();
            nums.sort_unstable();
            let complete = nums.len() == members.len()
                && nums.iter().enumerate().all(|(k, v)| *v == k as u32 + 1);
            if complete {
                for i in members {
                    f.set(i, "track_total", nums.len().to_string());
                }
            }
        }
        if f.all("disc_number")
            && let Some(max) = (0..n)
                .filter_map(|i| f.get(i, "disc_number").and_then(number))
                .max()
        {
            f.set_all("disc_total", &max.to_string());
        }
    }

    f.filled
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(stem: &str, folder: &str, values: &[(&str, &str)]) -> TrackInfo {
        TrackInfo {
            stem: stem.into(),
            folder: folder.into(),
            unreadable: Vec::new(),
            values: values
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
        }
    }

    fn val<'a>(t: &'a TrackInfo, k: &str) -> Option<&'a str> {
        t.values.get(k).map(String::as_str)
    }

    #[test]
    fn file_names() {
        assert_eq!(parse_stem("03 Title"), (None, Some(3), "Title"));
        assert_eq!(parse_stem("03. Title"), (None, Some(3), "Title"));
        assert_eq!(parse_stem("2-05 - Title"), (Some(2), Some(5), "Title"));
        assert_eq!(parse_stem("1.07 Title"), (Some(1), Some(7), "Title"));
        assert_eq!(parse_stem("1999 Remix"), (None, None, "1999 Remix"));
        assert_eq!(parse_stem("Title"), (None, None, "Title"));
        assert_eq!(parse_stem("7S"), (None, None, "7S"));
        assert_eq!(parse_stem("# 01. ABSOLUTE"), (None, Some(1), "ABSOLUTE"));
        assert_eq!(parse_stem("# Colorful"), (None, None, "Colorful"));
        // Three digits are a track; four are part of the title.
        assert_eq!(parse_stem("123-4 Title"), (None, Some(123), "4 Title"));
        assert_eq!(parse_stem("1234"), (None, None, "1234"));
        // A disc-track that runs into the title is a track.
        assert_eq!(parse_stem("1-03abc"), (None, Some(1), "03abc"));
        assert_eq!(folder_year("Album (2003) [FLAC]").as_deref(), Some("2003"));
        assert_eq!(folder_year("Album [1999]").as_deref(), Some("1999"));
        assert_eq!(folder_year("Album (1899) (20034)"), None);
    }

    #[test]
    fn album_artist_and_artist_fill_each_other() {
        let opts = Autofill::default();
        let mut t = vec![
            track("01 A", "x", &[("artist", "Kano")]),
            track("02 B", "x", &[("artist", "Kano")]),
        ];
        fill(&opts, "x", &mut t);
        assert_eq!(val(&t[0], "album_artist"), Some("Kano"));
        let mut t = vec![
            track("01 A", "x", &[("artist", "A")]),
            track("02 B", "x", &[("artist", "B")]),
        ];
        fill(&opts, "x", &mut t);
        assert_eq!(val(&t[1], "album_artist"), Some(VARIOUS_ARTISTS));
        let mut t = vec![
            track("01 A", "x", &[("album_artist", "Ado")]),
            track(
                "02 B",
                "x",
                &[("artist", "Ado feat. X"), ("album_artist", "Ado")],
            ),
        ];
        let filled = fill(&opts, "x", &mut t);
        assert_eq!(val(&t[0], "artist"), Some("Ado"));
        assert_eq!(
            val(&t[1], "artist"),
            Some("Ado feat. X"),
            "existing values are never changed"
        );
        assert!(filled[0].contains(&"artist") && !filled[1].contains(&"artist"));
    }

    #[test]
    fn single_disc_and_totals() {
        let opts = Autofill::default();
        let mut t = vec![
            track("01 A", "Album", &[]),
            track("02 B", "Album", &[]),
            track("03 C", "Album", &[]),
        ];
        fill(&opts, "Album", &mut t);
        assert_eq!(val(&t[0], "disc_number"), Some("1"));
        assert_eq!(val(&t[0], "disc_total"), Some("1"));
        assert_eq!(val(&t[2], "track_total"), Some("3"));
        // A repeated track number suggests two discs: don't guess.
        let mut t = vec![track("01 A", "Album", &[]), track("01 B", "Album", &[])];
        fill(&opts, "Album", &mut t);
        assert_eq!(val(&t[0], "disc_number"), None);
        // A gap in the numbering means the total isn't known.
        let mut t = vec![track("01 A", "Album", &[]), track("03 C", "Album", &[])];
        fill(&opts, "Album", &mut t);
        assert_eq!(val(&t[0], "track_total"), None);
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn a_tag_that_cant_be_read_isnt_empty() {
        let opts = Autofill {
            album_and_year_from_folder: true,
            ..Default::default()
        };
        let mut t = vec![
            track("01 A", "Album (2003)", &[]),
            track("02 B", "Album (2003)", &[("date", "2012")]),
        ];
        t[0].unreadable = vec!["date"];
        let filled = fill(&opts, "Album (2003)", &mut t);
        assert_eq!(val(&t[0], "date"), None);
        assert!(!filled[0].contains(&"date"));
        // The folder's year is for albums without any date.
        t[1].values.remove("date");
        fill(&opts, "Album (2003)", &mut t);
        assert_eq!(val(&t[1], "date"), None);
    }

    #[test]
    fn one_track_albums_are_track_and_disc_one_of_one() {
        let mut t = vec![track("# Colorful", "Colorful", &[("title", "Colorful")])];
        fill(&Autofill::default(), "Colorful", &mut t);
        assert_eq!(val(&t[0], "track_number"), Some("1"));
        assert_eq!(val(&t[0], "track_total"), Some("1"));
        assert_eq!(val(&t[0], "disc_number"), Some("1"));
    }

    #[test]
    fn disc_folders() {
        let opts = Autofill::default();
        let mut t = vec![
            track("01 A", "CD1", &[]),
            track("01 B", "CD2", &[]),
            track("02 C", "CD2", &[]),
        ];
        fill(&opts, "Album", &mut t);
        assert_eq!(val(&t[1], "disc_number"), Some("2"));
        assert_eq!(val(&t[0], "disc_total"), Some("2"));
        assert_eq!(val(&t[0], "track_total"), Some("1"));
        assert_eq!(val(&t[2], "track_total"), Some("2"));
        // A disc total the album already has wins over the number of folders.
        let mut t = vec![
            track("01 A", "CD1", &[("disc_total", "3")]),
            track("01 B", "CD2", &[]),
        ];
        fill(&opts, "Album", &mut t);
        assert_eq!(val(&t[1], "disc_total"), Some("3"));
    }

    #[test]
    fn album_tags_spread_only_when_tracks_agree() {
        let opts = Autofill::default();
        let mut t = vec![
            track("01 A", "x", &[("genre", "Pop")]),
            track("02 B", "x", &[]),
        ];
        fill(&opts, "x", &mut t);
        assert_eq!(val(&t[1], "genre"), Some("Pop"));
        let mut t = vec![
            track("01 A", "x", &[("genre", "Pop")]),
            track("02 B", "x", &[("genre", "Rock")]),
            track("03 C", "x", &[]),
        ];
        fill(&opts, "x", &mut t);
        assert_eq!(val(&t[2], "genre"), None);
    }

    #[test]
    fn folder_guesses_are_opt_in() {
        let mut t = vec![track("01 A", "x", &[])];
        fill(&Autofill::default(), "Thaw (2015)", &mut t);
        assert_eq!(val(&t[0], "album"), None);
        assert_eq!(val(&t[0], "date"), None);
        let opts = Autofill {
            album_and_year_from_folder: true,
            ..Autofill::default()
        };
        fill(&opts, "Thaw (2015)", &mut t);
        assert_eq!(val(&t[0], "album"), Some("Thaw (2015)"));
        assert_eq!(val(&t[0], "date"), Some("2015"));
    }

    #[test]
    fn everything_off_fills_nothing() {
        let off: Autofill = serde_json::from_str(
            r#"{"artists_from_each_other":false,"album_tags_from_tracks":false,"numbers_and_totals":false,
                "number_and_title_from_file_name":false}"#,
        )
        .unwrap();
        let mut t = vec![track("01 A", "CD1", &[("artist", "X")])];
        assert!(fill(&off, "x", &mut t).iter().all(Vec::is_empty));
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn settings_saved_with_the_twelve_older_switches_load() {
        let old = r#"{"album_artist_from_artist":false,"various_artists":true,"artist_from_album_artist":true,
            "album_tags_from_tracks":true,"single_track":true,"single_disc":false,"disc_from_folder":true,"totals":true,
            "track_from_file_name":true,"title_from_file_name":false,"album_from_folder":true,"year_from_folder":true}"#;
        assert_eq!(
            serde_json::from_str::<Autofill>(old).unwrap(),
            Autofill::default()
        );
    }
}
