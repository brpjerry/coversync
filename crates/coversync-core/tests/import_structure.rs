//! What an import plan makes of a folder structure with optional parts, on
//! real (tiny) audio files: which values have to agree across an album.

#[path = "common/mod.rs"]
mod samples;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use coversync_core::cover::CoverCache;
use coversync_core::import::{self, Edits, ImportPlan, ImportResult};
use coversync_core::model::Album;
use coversync_core::scan::{self, Progress};
use coversync_core::split::Splitter;
use coversync_core::substitute::Substitution;
use coversync_core::{
    Collection, HiddenStats, InboxSetup, IngestMode, Library, LibrarySetup, tags,
};

struct Setup {
    _dir: tempfile::TempDir,
    root: PathBuf,
    lib: Library,
    covers: CoverCache,
    album: String,
    /// The album's tracks' ids, in order.
    tracks: Vec<i64>,
}

/// An Inbox album "Record" of two tracks, One and Two, numbered 1 and 2,
/// and a Library folder with `structure`.
fn setup(structure: &str) -> Setup {
    setup_of(&["One", "Two"], structure)
}

/// The same with these tracks.
fn setup_of(titles: &[&str], structure: &str) -> Setup {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().canonicalize().unwrap();
    for sub in ["Inbox", "Lib", "cache"] {
        fs::create_dir(dir.join(sub)).unwrap();
    }
    let (inbox, root) = (dir.join("Inbox"), dir.join("Lib"));
    let lib = Library::open_in(&dir.join("state")).unwrap();
    lib.set_inbox_setup(InboxSetup {
        folder: Some(inbox.display().to_string()),
        ..Default::default()
    })
    .unwrap();
    lib.set_library_setup(LibrarySetup {
        folder: Some(root.display().to_string()),
        structure: structure.into(),
        ..Default::default()
    })
    .unwrap();
    for (n, title) in (1..).zip(titles) {
        track(&inbox.join(format!("Record/{n}.flac")), title, n);
    }
    let covers = CoverCache::new(dir.join("cache")).unwrap();
    let roots = [
        (inbox, Collection::Inbox),
        (root.clone(), Collection::Library),
    ];
    scan::scan(&lib, &covers, &roots, &Progress::default()).unwrap();
    let album = listed(&lib, Collection::Inbox)[0].id.clone();
    let tracks = track_ids(&lib, &album);
    Setup {
        _dir: temp,
        root,
        lib,
        covers,
        album,
        tracks,
    }
}

fn track_ids(lib: &Library, album: &str) -> Vec<i64> {
    let detail = lib.album(album).unwrap().unwrap();
    detail.tracks.iter().map(|t| t.id).collect()
}

/// The albums of `collection`.
fn listed(lib: &Library, collection: Collection) -> Vec<Album> {
    lib.albums(collection, &[], &[], &Splitter::default(), &[], None)
        .unwrap()
}

/// A tiny FLAC tagged with `title`, album "Record" and track `n`.
fn track(path: &Path, title: &str, n: u32) {
    samples::flac(path, &[]);
    let edit = [
        ("title", title.into()),
        ("album", "Record".into()),
        ("track_number", n.to_string()),
    ];
    tags::write(path, &edit, &[]).unwrap();
}

impl Setup {
    /// Each track's `edits`, by its id.
    fn edits<const N: usize>(&self, edits: [&[(&str, &str)]; N]) -> Edits {
        assert_eq!(N, self.tracks.len(), "edits for every track");
        let values = |pairs: &[(&str, &str)]| {
            let pairs = pairs.iter();
            pairs.map(|(k, v)| (k.to_string(), v.to_string())).collect()
        };
        let tracks = self.tracks.iter().zip(edits);
        tracks.map(|(id, pairs)| (*id, values(pairs))).collect()
    }

    /// The plan with each track's `edits`.
    fn plan<const N: usize>(&self, edits: [&[(&str, &str)]; N]) -> ImportPlan {
        import::plan(&self.lib, &self.album, &self.edits(edits), None).unwrap()
    }

    /// Checks what the plan with each track's `edits` says: `Ok` with where
    /// the tracks go, or `Err` with the tags that differ and have to match.
    #[track_caller]
    fn check<const N: usize>(
        &self,
        edits: [&[(&str, &str)]; N],
        expected: Result<[&str; N], &[&str]>,
    ) {
        let plan = self.plan(edits);
        assert_eq!(plan.disagree, expected.err().unwrap_or_default());
        assert_eq!(plan.ready(), expected.is_ok(), "{plan:?}");
        if let Ok(dests) = expected {
            assert_eq!(self.dests(&plan), dests);
        }
    }

    fn import(&self, edits: Edits) -> ImportResult {
        import::execute(&self.lib, &self.covers, &self.album, &edits, None).unwrap()
    }

    /// Where each track would go, under the Library folder.
    fn dests(&self, plan: &ImportPlan) -> Vec<String> {
        plan.tracks
            .iter()
            .map(|t| {
                let dest = PathBuf::from(t.dest.as_deref().unwrap());
                dest.strip_prefix(&self.root).unwrap().display().to_string()
            })
            .collect()
    }
}

/// Date the Inbox files as another tagger can (a typed date that can't be
/// read would be refused), and rescan.
fn date_and_rescan(s: &Setup, dates: [&str; 2]) {
    use lofty::prelude::*;
    let inbox = s.root.parent().unwrap().join("Inbox/Record");
    for (n, date) in (1..).zip(dates) {
        let path = inbox.join(format!("{n}.flac"));
        let mut file = lofty::read_from_path(&path).unwrap();
        let tag = file.primary_tag_mut().unwrap();
        tag.insert_text(lofty::tag::ItemKey::RecordingDate, date.into());
        file.save_to_path(&path, lofty::config::WriteOptions::default())
            .unwrap();
    }
    rescan(s);
}

#[test]
fn a_date_with_no_year_leaves_a_required_year_unplaced() {
    let s = setup("{year}/{album}/{title}");
    date_and_rescan(&s, ["03.05.99"; 2]);
    let plan = s.plan([&[], &[]]);
    assert!(!plan.ready());
    // The dialog offers the date to fill in again.
    assert_eq!(plan.failing, ["date"]);
    assert_eq!(
        plan.problems,
        ["Date \"03.05.99\" doesn't contain a 4-digit year for {year} in the folder structure."]
    );
    // Optional, it's left out.
    let s = setup("{album}< ({year})>/{title}");
    date_and_rescan(&s, ["03.05.99"; 2]);
    s.check([&[], &[]], Ok(["Record/One.flac", "Record/Two.flac"]));
}

#[test]
fn optional_album_wide_values_have_to_agree() {
    let s = setup("{album}< ({genre})>/<{track_number} - >{title}");
    let rock = &[("genre", "Rock")];
    // Not required: an album without a genre goes in one folder.
    s.check(
        [&[], &[]],
        Ok(["Record/01 - One.flac", "Record/02 - Two.flac"]),
    );
    s.check(
        [rock, rock],
        Ok(["Record (Rock)/01 - One.flac", "Record (Rock)/02 - Two.flac"]),
    );
    // Two genres, or one on one track only, would split the album.
    s.check([rock, &[("genre", "Pop")]], Err(&["genre"]));
    s.check([rock, &[]], Err(&["genre"]));
}

// Bugs caught: 0, False positives: 0
#[test]
fn tracks_that_would_share_a_file_name_arent_imported() {
    let s = setup("{album}/{title}");
    assert!(s.plan([&[], &[]]).ready());
    let plan = s.plan([&[], &[("title", "One")]]);
    assert_eq!(plan.problems.len(), 1, "{:?}", plan.problems);
    assert!(!plan.ready());
}

#[test]
fn values_only_in_parts_every_track_leaves_out_needn_t_agree() {
    let s = setup("{album}< ({genre} {label})>/<{track_number} - >{title}");
    // No track has a label: the part goes on both, whatever their genres.
    s.check(
        [&[("genre", "Rock")], &[("genre", "Pop")]],
        Ok(["Record/01 - One.flac", "Record/02 - Two.flac"]),
    );
    // A label on one track keeps the part there: then they differ.
    s.check(
        [&[("genre", "Rock"), ("label", "L")], &[("genre", "Rock")]],
        Err(&["label"]),
    );
}

#[test]
fn an_albums_discs_have_to_count_alike() {
    let s = setup("{album}/<{disc_number}-><{track_number} - >{title}");
    let disc = |n: &'static str, total: &'static str| [("disc_number", n), ("disc_total", total)];
    // Totals spelt differently but the same: one disc, no disc numbers.
    s.check(
        [&disc("1", "1"), &disc("1", "01")],
        Ok(["Record/01 - One.flac", "Record/02 - Two.flac"]),
    );
    // Two discs: both numbered.
    s.check(
        [&disc("1", "2"), &disc("2", "2")],
        Ok(["Record/1-01 - One.flac", "Record/2-02 - Two.flac"]),
    );
    // "1 of 1" and "2 of 2", as separate totals or in the disc numbers
    // alone: the first disc would go without its number.
    s.check([&disc("1", "1"), &disc("2", "2")], Err(&["disc_total"]));
    s.check([&disc("1/1", ""), &disc("2/2", "")], Err(&["disc_total"]));
}

/// The import dialog lists each problem once, and can't show two equal lines:
/// one wrong value for the album is one line, and one for a track names it.
// Bugs caught: 0, False positives: 0
#[test]
fn a_wrong_value_is_reported_once() {
    let s = setup("{album}/{disc_number}-{title}");
    let retag = |track_no: &str| {
        for n in [1, 2] {
            let path = s
                .root
                .parent()
                .unwrap()
                .join(format!("Inbox/Record/{n}.flac"));
            let edit = [
                ("track_number", track_no.into()),
                ("disc_number", n.to_string()),
            ];
            tags::write(&path, &edit, &[]).unwrap();
        }
        rescan(&s);
    };
    let problems = |kind: &str, value: &str| s.plan([&[(kind, value)], &[(kind, value)]]).problems;
    let refused = |kind: &str, value: &str| {
        let e = tags::validate_kind(kind, value).unwrap_err();
        e.to_string()
    };
    let (year, number) = (refused("date", "200"), refused("track_number", "x"));
    // Two discs, each with a first track.
    retag("1");
    assert_eq!(problems("date", "200"), [year.as_str()]);
    assert_eq!(
        problems("track_number", "x"),
        [format!("Track 1: {number}")]
    );
    // Without track numbers.
    retag("");
    assert_eq!(problems("date", "200"), [year]);
    assert_eq!(
        problems("track_number", "x"),
        [format!("1.flac: {number}"), format!("2.flac: {number}")]
    );
}

#[test]
fn names_are_split_at_library_setups_phrases() {
    let s = setup("{album_artist}/{album}/<{track_number} - >{title}");
    let inbox = s.root.parent().unwrap().join("Inbox/Record");
    for (n, artist) in [(1, "Ado feat. Eve"), (2, "Rin (CV. Riho)")] {
        let edit = [
            ("artist", artist.into()),
            ("album_artist", "Ado feat. Eve".into()),
        ];
        tags::write(&inbox.join(format!("{n}.flac")), &edit, &[]).unwrap();
    }
    let plan = s.plan([&[], &[]]);
    assert_eq!(plan.split, ["artist", "album_artist"]);
    assert!(plan.substituted.is_empty());
    // Split, not filled: autofill reports only what it filled.
    assert!(
        !plan.autofilled.iter().any(|k| k == "artist")
            && !plan.autofilled.iter().any(|k| k == "album_artist"),
        "{:?}",
        plan.autofilled
    );
    assert_eq!(plan.tracks[0].autofilled["artist"], "Ado;Eve");
    assert_eq!(plan.tracks[1].autofilled["artist"], "Rin;Riho");
    // The folder takes the first name.
    assert_eq!(
        s.dests(&plan),
        ["Ado/Record/01 - One.flac", "Ado/Record/02 - Two.flac"]
    );
    // So only that one has to match.
    s.check(
        [&[("album_artist", "Ado;Rin")], &[]],
        Ok(["Ado/Record/01 - One.flac", "Ado/Record/02 - Two.flac"]),
    );
    s.check(
        [&[("album_artist", "Eve;Ado")], &[]],
        Err(&["album_artist"]),
    );
    // What's typed in the dialog stays as typed.
    let plan = s.plan([&[("artist", "Ado feat. Eve")], &[("artist", "Rin")]]);
    assert_eq!(plan.split, ["album_artist"]);

    // The copies get the names split.
    let done = s.import(Edits::new());
    assert_eq!(done.files, 2);
    let copy =
        |name: &str| tags::read_kinds(&s.root.join("Ado/Record").join(name), false, &[]).unwrap();
    assert_eq!(copy("01 - One.flac").values["artist"], "Ado;Eve");
    assert_eq!(copy("02 - Two.flac").values["artist"], "Rin;Riho");
    assert_eq!(copy("02 - Two.flac").values["album_artist"], "Ado;Eve");
}

#[test]
fn substitutions_change_tags_on_import_once_names_are_split() {
    let s = setup("{album_artist}/{album}/<{track_number} - >{title}");
    let mut setup = s.lib.library_setup().unwrap();
    setup.rules.substitutions = vec![
        Substitution {
            expression: r"s/ \(Live\)$//".into(),
            tags: vec!["title".into()],
        },
        Substitution {
            expression: r"s/^Ado$/\U&/".into(),
            tags: vec!["artist".into(), "album_artist".into()],
        },
    ];
    s.lib.set_library_setup(setup).unwrap();
    let inbox = s.root.parent().unwrap().join("Inbox/Record");
    for (n, title) in [(1, "One (Live)"), (2, "Two")] {
        let edit = [
            ("title", title.into()),
            ("artist", "Ado feat. Eve".into()),
            ("album_artist", "Ado".into()),
        ];
        tags::write(&inbox.join(format!("{n}.flac")), &edit, &[]).unwrap();
    }
    let plan = s.plan([&[], &[]]);
    assert_eq!(plan.split, ["artist"]);
    assert_eq!(plan.substituted, ["title", "artist", "album_artist"]);
    assert_eq!(plan.tracks[0].autofilled["title"], "One");
    assert!(!plan.tracks[1].autofilled.contains_key("title"));
    // Each name on its own, once split.
    assert_eq!(plan.tracks[0].autofilled["artist"], "ADO;Eve");
    assert_eq!(
        s.dests(&plan),
        ["ADO/Record/01 - One.flac", "ADO/Record/02 - Two.flac"]
    );
    // What's typed in the dialog stays as typed.
    let plan = s.plan([&[("title", "One (Live)")], &[]]);
    assert_eq!(plan.substituted, ["artist", "album_artist"]);

    s.import(Edits::new());
    let copy = tags::read_kinds(&s.root.join("ADO/Record/01 - One.flac"), false, &[]).unwrap();
    assert_eq!(copy.values["title"], "One");
    assert_eq!(copy.values["artist"], "ADO;Eve");
    assert_eq!(copy.values["album_artist"], "ADO");
}

#[test]
fn a_collection_picked_on_import_is_a_folder_and_none_is_none() {
    let s = setup("{collection}/{album}/<{track_number} - >{title}");
    let plan = s.plan([&[], &[]]);
    assert!(plan.ready(), "{:?}", plan.problems);
    assert_eq!(
        s.dests(&plan),
        ["Record/01 - One.flac", "Record/02 - Two.flac"]
    );
    let saga: &[(&str, &str)] = &[("collection", "Saga")];
    let plan = s.plan([saga, saga]);
    assert_eq!(
        s.dests(&plan),
        ["Saga/Record/01 - One.flac", "Saga/Record/02 - Two.flac"]
    );

    // A comment coversync has no kind for.
    let original = s.root.parent().unwrap().join("Inbox/Record/1.flac");
    samples::flac(
        &original,
        &["TITLE=One", "ALBUM=Record", "TRACKNUMBER=1", "CDTOC=1+96"],
    );
    let was = fs::read(&original).unwrap();
    // A read-only original still takes its tags, in a copy coversync can
    // edit again.
    fs::set_permissions(
        s.root.parent().unwrap().join("Inbox/Record/2.flac"),
        fs::Permissions::from_mode(0o444),
    )
    .unwrap();
    s.import(s.edits([saga, saga]));
    let kept = tags::file_tags(&s.root.join("Saga/Record/01 - One.flac"), ";", &[]).unwrap();
    assert_eq!(kept.values["collection"], "Saga");
    assert_eq!(kept.other, [("CDTOC".into(), "1+96".into())]);
    assert_eq!(fs::read(&original).unwrap(), was);
    let path = s.root.join("Saga/Record/02 - Two.flac");
    let copy = tags::read_kinds(&path, false, &[]).unwrap();
    assert_eq!(copy.values["collection"], "Saga");
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o644
    );
}

#[test]
fn an_undone_import_leaves_the_library_and_shows_in_the_inbox_again() {
    let s = setup("{collection}/{album}/<{track_number} - >{title}");
    let dir = s.root.parent().unwrap().to_path_buf();
    let saga: &[(&str, &str)] = &[("collection", "Saga")];
    let done = s.import(s.edits([saga, saga]));
    // A cover, as the art rule may place one.
    fs::write(s.root.join("Saga/Record/cover.jpg"), "art").unwrap();
    assert!(s.lib.album(&done.album_id).unwrap().unwrap().undo_import);
    assert!(
        s.lib.album(&s.album).unwrap().is_none(),
        "hidden in the Inbox"
    );

    // Not while an original is missing: the Library has the only copy.
    let original = dir.join("Inbox/Record/1.flac");
    let aside = dir.join("1.flac");
    fs::rename(&original, &aside).unwrap();
    let err = import::undo(&s.lib, &s.covers, &done.album_id)
        .unwrap_err()
        .to_string();
    assert!(err.contains("only copy"), "{err}");
    assert!(s.root.join("Saga/Record/01 - One.flac").exists());
    fs::rename(&aside, &original).unwrap();

    let undone = import::undo(&s.lib, &s.covers, &done.album_id).unwrap();
    assert_eq!(
        (undone.inbox_id.as_str(), undone.files),
        (s.album.as_str(), 2)
    );
    // The Library folder holds only coversync's own database again.
    let left: Vec<String> = fs::read_dir(&s.root)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(left.iter().all(|n| n.starts_with(".coversync")), "{left:?}");
    assert!(s.lib.album(&done.album_id).unwrap().is_none());
    assert_eq!(s.lib.hidden_stats().unwrap(), HiddenStats::default());
    rescan(&s);
    let back = s.lib.album(&s.album).unwrap().unwrap();
    assert_eq!(back.tracks.len(), 2);
    assert!(!back.undo_import);
    // Nothing left to undo.
    assert!(import::undo(&s.lib, &s.covers, &done.album_id).is_err());
}

/// Imports the album in Move mode, with a trash folder at `trash`.
fn move_import(s: &Setup, trash: &Path) -> ImportResult {
    let mut inbox = s.lib.inbox_setup().unwrap();
    inbox.ingest = IngestMode::Move;
    inbox.trash = Some(trash.display().to_string());
    s.lib.set_inbox_setup(inbox).unwrap();
    s.import(Edits::new())
}

// A Move import's originals wait in the trash folder, and undoing it puts
// them back as they were, their cover with them.
// Bugs caught: 0, False positives: 0
#[test]
fn an_undone_move_brings_the_originals_back_from_the_trash() {
    let s = setup("{album}/<{track_number} - >{title}");
    let dir = s.root.parent().unwrap().to_path_buf();
    let (inbox, trash) = (dir.join("Inbox/Record"), dir.join("Trash"));
    image::RgbImage::new(8, 8)
        .save(inbox.join("cover.png"))
        .unwrap();
    // Covers are looked for again once a track has changed.
    touch_and_rescan(&s, [1_500_000_000, 1_600_000_000]);
    assert!(s.lib.cover_source(&s.album).unwrap().is_some());
    let was = fs::read(inbox.join("1.flac")).unwrap();

    let done = move_import(&s, &trash);
    assert_eq!((done.mode, done.not_moved), (IngestMode::Move, None));
    assert!(!inbox.join("1.flac").exists());
    assert!(inbox.join("cover.png").exists(), "only the tracks go");
    assert_eq!(fs::read(trash.join("Record/1.flac")).unwrap(), was);
    rescan(&s);
    assert!(s.lib.album(&s.album).unwrap().is_none());
    let undoable = || s.lib.album(&done.album_id).unwrap().unwrap().undo_import;
    assert!(undoable());

    // Refused, with nothing changed, while another file has an original's
    // place, or once the trash folder has lost one.
    let refused = || {
        let err = import::undo(&s.lib, &s.covers, &done.album_id).unwrap_err();
        assert!(s.root.join("Record/01 - One.flac").exists());
        assert!(trash.join("Record/1.flac").exists());
        err.to_string()
    };
    fs::write(inbox.join("2.flac"), "another").unwrap();
    assert!(refused().contains("2.flac"));
    fs::remove_file(inbox.join("2.flac")).unwrap();
    fs::rename(trash.join("Record/2.flac"), dir.join("2.flac")).unwrap();
    assert!(!undoable());
    assert!(refused().contains("only copy"));
    fs::rename(dir.join("2.flac"), trash.join("Record/2.flac")).unwrap();

    let undone = import::undo(&s.lib, &s.covers, &done.album_id).unwrap();
    assert_eq!((undone.inbox_id, undone.files), (s.album.clone(), 2));
    assert!(s.lib.album(&done.album_id).unwrap().is_none());
    assert_eq!(fs::read(inbox.join("1.flac")).unwrap(), was);
    assert_eq!(fs::read_dir(&trash).unwrap().count(), 0);
    let back = s.lib.album(&s.album).unwrap().unwrap();
    assert_eq!(back.tracks.len(), 2);
    assert!(s.lib.cover_source(&s.album).unwrap().is_some());
    assert_eq!(s.lib.hidden_stats().unwrap(), HiddenStats::default());
}

// An original that can't go back leaves the Library's copies alone, and the
// undo can be done again.
// Bugs caught: 0, False positives: 0
#[test]
fn an_undo_stopped_part_way_can_be_done_again() {
    let s = setup("{album}/<{track_number} - >{title}");
    let dir = s.root.parent().unwrap().to_path_buf();
    // Two discs, and a file takes the place of the second's folder.
    let inbox = dir.join("Inbox/Record");
    for n in [1, 2] {
        fs::create_dir(inbox.join(format!("CD{n}"))).unwrap();
        let name = format!("{n}.flac");
        fs::rename(inbox.join(&name), inbox.join(format!("CD{n}/{name}"))).unwrap();
    }
    rescan(&s);
    let done = move_import(&s, &dir.join("Trash"));
    fs::remove_dir(inbox.join("CD2")).unwrap();
    fs::write(inbox.join("CD2"), "in the way").unwrap();
    let undo = || import::undo(&s.lib, &s.covers, &done.album_id);
    assert!(undo().unwrap_err().to_string().contains("wasn't undone"));
    let library = s.lib.album(&done.album_id).unwrap().unwrap();
    assert_eq!((library.tracks.len(), library.undo_import), (2, true));
    assert!(s.lib.album(&s.album).unwrap().is_none(), "still hidden");

    fs::remove_file(inbox.join("CD2")).unwrap();
    assert_eq!(undo().unwrap().files, 2);
    assert_eq!(s.lib.album(&s.album).unwrap().unwrap().tracks.len(), 2);
}

// With a trash folder that can't take them, the originals stay, hidden as a
// Copy import's.
// Bugs caught: 0, False positives: 0
#[test]
fn a_move_without_its_trash_folder_is_a_copy() {
    let s = setup("{album}/<{track_number} - >{title}");
    let dir = s.root.parent().unwrap().to_path_buf();
    let done = move_import(&s, &dir.join("Unmounted/Trash"));
    assert_eq!(done.mode, IngestMode::Copy);
    let why = done.not_moved.expect("says why");
    assert!(why.contains("Unmounted"), "{why}");
    assert!(dir.join("Inbox/Record/1.flac").exists());
    assert_eq!(s.lib.hidden_stats().unwrap().files, 2);
    assert!(s.lib.album(&done.album_id).unwrap().unwrap().undo_import);
}

/// A mono 8 kHz WAV of a second's ramp: 16-bit samples, or 32-bit floats
/// FLAC can't hold.
fn ramp(path: &Path, float: bool) {
    let data: Vec<u8> = (0..8000u32)
        .flat_map(|i| match float {
            true => (i as f32 / 8000.0 + 0.000_01).to_le_bytes().to_vec(),
            false => ((i % 2000) as i16 * 16).to_le_bytes().to_vec(),
        })
        .collect();
    samples::wav(path, float, &data);
}

#[test]
fn lossless_audio_that_isnt_flac_is_converted_with_its_tags() {
    if !coversync_core::transcode::available() {
        eprintln!("ffmpeg isn't installed: skipped");
        return;
    }
    let s = setup("{collection}/{album}/<{track_number} - >{title}");
    let inbox = s.root.parent().unwrap().join("Inbox/Record");
    fs::remove_file(inbox.join("2.flac")).unwrap();
    ramp(&inbox.join("2.wav"), false);
    let wv = inbox.join("3.wv");
    fs::write(&wv, include_bytes!("fixtures/silence.wv")).unwrap();
    for (n, path) in [(2, &inbox.join("2.wav")), (3, &wv)] {
        if n == 2 {
            // The album's collection (the WavPack gets it from autofill),
            // and a BPM ID3v2 holds as an integer.
            let kinds = [
                ("title", "Track 2".to_string()),
                ("album", "Record".to_string()),
                ("track_number", "2".to_string()),
                ("collection", "Saga".to_string()),
                ("bpm", "120".to_string()),
            ];
            tags::write(path, &kinds, &[]).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o640)).unwrap();
        } else {
            // Not written by coversync: an APE tag, with a cover as an item.
            let mut ape = lofty::ape::ApeTag::default();
            let mut cover = b"front.png\0".to_vec();
            let mut png = std::io::Cursor::new(Vec::new());
            image::DynamicImage::new_rgb8(4, 4)
                .write_to(&mut png, image::ImageFormat::Png)
                .unwrap();
            cover.extend(png.into_inner());
            let text = |v: &str| lofty::tag::ItemValue::Text(v.into());
            for (key, value) in [
                ("Album", text("Record")),
                ("Title", text("Track 3")),
                ("Track", text("3")),
                ("Cover Art (Front)", lofty::tag::ItemValue::Binary(cover)),
            ] {
                ape.insert(lofty::ape::ApeItem::new(key.into(), value).unwrap());
            }
            lofty::tag::TagExt::save_to_path(&ape, path, lofty::config::WriteOptions::default())
                .unwrap();
        }
    }
    rescan(&s);
    let album = s.lib.album(&s.album).unwrap().unwrap();
    assert_eq!(album.tracks.len(), 3);
    let plan = import::plan(&s.lib, &s.album, &Edits::new(), None).unwrap();
    assert!(plan.ready(), "{:?}", plan.problems);
    let converted: Vec<bool> = plan.tracks.iter().map(|t| t.to_flac).collect();
    assert_eq!(converted, [false, true, true]);

    s.import(Edits::new());
    for (name, title) in [
        ("02 - Track 2.flac", "Track 2"),
        ("03 - Track 3.flac", "Track 3"),
    ] {
        let path = s.root.join("Saga/Record").join(name);
        let file = lofty::probe::Probe::open(&path)
            .unwrap()
            .guess_file_type()
            .unwrap();
        assert_eq!(
            file.file_type(),
            Some(lofty::file::FileType::Flac),
            "{name}"
        );
        let read = tags::read_kinds(&path, true, &[]).unwrap();
        assert_eq!(read.values["title"], title);
        assert_eq!(read.values["collection"], "Saga");
        if name.starts_with("02") {
            assert_eq!(read.values["bpm"], "120");
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o640);
        } else {
            assert!(read.has_art, "the APE tag's cover");
        }
    }
    let names = |dir: &Path| -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    };
    // Nothing of the conversion is left beside the tracks.
    assert_eq!(
        names(&s.root.join("Saga/Record")),
        ["01 - One.flac", "02 - Track 2.flac", "03 - Track 3.flac"]
    );
}

#[test]
fn float_audio_isnt_imported() {
    if !coversync_core::transcode::available() {
        eprintln!("ffmpeg isn't installed: skipped");
        return;
    }
    let s = setup("{album}/<{track_number} - >{title}");
    let inbox = s.root.parent().unwrap().join("Inbox/Record");
    fs::remove_file(inbox.join("2.flac")).unwrap();
    ramp(&inbox.join("2.wav"), true);
    let edit = [
        ("title", "Two".into()),
        ("album", "Record".into()),
        ("track_number", "2".into()),
    ];
    tags::write(&inbox.join("2.wav"), &edit, &[]).unwrap();
    rescan(&s);
    let refused = import::execute(&s.lib, &s.covers, &s.album, &Edits::new(), None)
        .unwrap_err()
        .to_string();
    assert!(refused.contains("losslessly"), "{refused}");
    // Nothing is left: no copy, no conversion.
    let left = fs::read_dir(s.root.join("Record")).map_or(0, |d| d.count());
    assert_eq!(left, 0);
}

#[test]
fn an_album_artist_autofill_fills_from_the_artist_is_split_too() {
    let s = setup("{album_artist}/{album}/<{track_number} - >{title}");
    let inbox = s.root.parent().unwrap().join("Inbox/Record");
    for n in [1, 2] {
        let edit = [("artist", "Ado feat. Eve".into())];
        tags::write(&inbox.join(format!("{n}.flac")), &edit, &[]).unwrap();
    }
    let plan = s.plan([&[], &[]]);
    assert!(
        plan.autofilled.iter().any(|k| k == "album_artist"),
        "{:?}",
        plan.autofilled
    );
    assert_eq!(plan.split, ["artist", "album_artist"]);
    assert_eq!(plan.tracks[0].autofilled["album_artist"], "Ado;Eve");
    // The folder takes the first name.
    assert_eq!(
        s.dests(&plan),
        ["Ado/Record/01 - One.flac", "Ado/Record/02 - Two.flac"]
    );
    // Nothing is split once the phrases are cleared.
    let mut setup = s.lib.library_setup().unwrap();
    setup.rules.split_at.clear();
    s.lib.set_library_setup(setup).unwrap();
    let plan = s.plan([&[], &[]]);
    assert!(plan.split.is_empty(), "{:?}", plan.split);
    assert!(!plan.tracks[0].autofilled.contains_key("artist"));
}

// Bugs caught: 0, False positives: 0
#[test]
fn autofill_leaves_a_date_that_cant_be_read_to_the_user() {
    let mut s = setup("{album}/<{track_number} - >{title}");
    let inbox = s.root.parent().unwrap().join("Inbox/Record");
    for (n, title, date) in [(1, "One", "2010/08/25"), (2, "Two", "2012")] {
        // Byte by byte: lofty doesn't write a date it can't read.
        let track = n.to_string();
        let mut frames = Vec::new();
        for (id, value) in [
            ("TIT2", title),
            ("TALB", "Record"),
            ("TRCK", &track),
            ("TYER", date),
        ] {
            frames.extend([id.as_bytes(), &[0, 0, 0, value.len() as u8 + 1, 0, 0, 0]].concat());
            frames.extend(value.as_bytes());
        }
        let mut mp3 = b"ID3\x03\0\0\0\0\0".to_vec();
        mp3.push(frames.len() as u8);
        mp3.extend(frames);
        mp3.extend(samples::MP3);
        fs::write(inbox.join(format!("{n}.mp3")), mp3).unwrap();
        fs::remove_file(inbox.join(format!("{n}.flac"))).unwrap();
    }
    rescan(&s);
    s.tracks = track_ids(&s.lib, &s.album);

    // Not the other track's date, nor the folder's year.
    let plan = s.plan([&[], &[]]);
    assert!(plan.ready(), "{:?}", plan.problems);
    assert!(!plan.tracks[0].autofilled.contains_key("date"));
    assert_eq!(plan.tracks[0].unreadable, ["date"]);
    let plan = s.plan([&[("date", "2010-08-25")], &[]]);
    assert!(plan.ready(), "{:?}", plan.problems);

    s.import(Edits::new());
    let copy = fs::read(s.root.join("Record/01 - One.mp3")).unwrap();
    assert!(copy.windows(10).any(|w| w == b"2010/08/25"));
    assert!(!copy.windows(4).any(|w| w == b"2012"));
}

/// Set the Inbox files' modification times, newest last, and rescan.
fn touch_and_rescan(s: &Setup, times: [u64; 2]) {
    let dir = s.root.parent().unwrap();
    for (n, secs) in [1, 2].into_iter().zip(times) {
        let file = fs::File::options()
            .write(true)
            .open(dir.join(format!("Inbox/Record/{n}.flac")))
            .unwrap();
        file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
            .unwrap();
    }
    rescan(s);
}

fn rescan(s: &Setup) {
    let dir = s.root.parent().unwrap();
    let roots = [
        (dir.join("Inbox"), Collection::Inbox),
        (s.root.clone(), Collection::Library),
    ];
    scan::scan(&s.lib, &s.covers, &roots, &Progress::default()).unwrap();
}

#[test]
fn preserve_modification_date_keeps_the_albums_inbox_date() {
    // Switched off, or with files dated January 1, 1970, the import time counts.
    for (keep_added, times, kept) in [
        (true, [1_500_000_000, 1_600_000_000], Some(1_600_000_000)),
        (false, [1_500_000_000, 1_600_000_000], None),
        (true, [0, 0], None),
    ] {
        let s = setup("{album}/<{track_number} - >{title}");
        touch_and_rescan(&s, times);
        // The Inbox's date: its newest file's.
        let inbox_date = listed(&s.lib, Collection::Inbox)[0].added_at;
        assert_eq!(inbox_date, times[1] as i64);
        let mut inbox = s.lib.inbox_setup().unwrap();
        inbox.keep_added = keep_added;
        s.lib.set_inbox_setup(inbox).unwrap();
        assert_eq!(s.plan([&[], &[]]).added, kept);

        let before = coversync_core::now();
        s.import(Edits::new());
        let library = listed(&s.lib, Collection::Library);
        assert_eq!(library.len(), 1);
        let added = library[0].added_at;
        match kept {
            Some(date) => assert_eq!(added, date),
            None => assert!(added >= before, "{added}"),
        }
        // A rescan keeps it.
        touch_and_rescan(&s, times);
        assert_eq!(listed(&s.lib, Collection::Library)[0].added_at, added);
    }
}

// Conditional folder structures only require and enforce agreement on the
// tags used by the branch an album actually takes (plus condition tags).
// Bugs caught: 0, False positives: 0
#[test]
fn conditional_structures_surface_branch_missing_tags_and_condition_disagreement() {
    let s = setup(
        r#"
{% if collection == "Soundtracks" %}
  {collection}/{album}
{% else %}
  {album_artist}/{album}
{% endif %}
/{title}
"#,
    );
    let soundtracks = ("collection", "Soundtracks");

    // Soundtracks branch: album_artist is neither required nor checked for agreement.
    s.check(
        [
            &[soundtracks, ("album_artist", "Composer A")],
            &[soundtracks, ("album_artist", "Composer B")],
        ],
        Ok(["Soundtracks/Record/One.flac", "Soundtracks/Record/Two.flac"]),
    );

    // Else branch (no collection): album_artist is surfaced in `failing` and `kinds`
    // (not as a generic error banner) so the import dialog offers an input for it.
    let plain = s.plan([&[], &[]]);
    assert!(plain.problems.is_empty(), "{:?}", plain.problems);
    assert_eq!(plain.failing, ["album_artist"]);
    assert!(plain.kinds.iter().any(|k| k == "album_artist"));
    assert_eq!(plain.tracks[0].missing, ["album_artist"]);

    // Tracks disagreeing on the condition variable itself (`collection`) are flagged.
    s.check(
        [
            &[soundtracks, ("album_artist", "Band")],
            &[("album_artist", "Band")],
        ],
        Err(&["collection"]),
    );
}

// Predicate disagreement catches multi-value splits (same first genre, different
// second genre), `single` flag disagreements (`track_total`), and ignores disc
// flags in branches no track takes.
// Bugs caught: 0, False positives: 0
#[test]
fn predicate_agreement_follows_the_selected_branch() {
    let s = setup(
        r#"
{% if genre == "Rock" %}
  Rock/{album_artist}/{album}/{% if not single %}{track_number} - {% endif %}{title}
{% elif collection == "Untaken" %}
  {% if multi_disc %}{disc_number}-{% endif %}{album}/{title}
{% else %}
  Other/{album}/{% if not single %}{track_number} - {% endif %}{title}
{% endif %}
"#,
    );
    // Use `; ` as separator so multi-value genres split.
    let mut ls = s.lib.library_setup().unwrap();
    ls.rules.separator = "; ".into();
    s.lib.set_library_setup(ls).unwrap();

    // Same first genre ("Pop"), different second genre ("Rock" vs "Jazz"):
    // tracks take different branches -> must flag `genre`.
    s.check(
        [
            &[("genre", "Pop; Rock"), ("album_artist", "Band")],
            &[("genre", "Pop; Jazz"), ("album_artist", "Band")],
        ],
        Err(&["genre"]),
    );
    // Same disc_total=1, different track_total (1 vs 2) -> `single` disagrees -> flags `track_total`.
    let jazz = |discs: &'static str, tracks: &'static str| {
        [
            ("genre", "Jazz"),
            ("disc_total", discs),
            ("track_total", tracks),
        ]
    };
    s.check([&jazz("1", "1"), &jazz("1", "2")], Err(&["track_total"]));
    // `multi_disc` only appears in the untaken `collection == "Untaken"` branch:
    // differing disc_total (when `single` isn't affected: track_total=2 on both) doesn't spuriously block.
    s.check(
        [&jazz("1", "2"), &jazz("2", "2")],
        Ok(["Other/Record/01 - One.flac", "Other/Record/02 - Two.flac"]),
    );
}

// Compound conditions attribute branch splits only to the atomic operands that
// actually differed across tracks.
// Bugs caught: 1, False positives: 2
#[test]
fn compound_conditions_name_only_the_tags_that_split_the_album() {
    let totals = |discs: &'static str, tracks: &'static str| {
        [("disc_total", discs), ("track_total", tracks)]
    };
    // On a 2-track, 1-disc album `single` is false on both tracks; only
    // `track_number` differs (allowed per track).
    let s = setup(r#"{album}/{% if single or track_number == "01" %}Lead - {% endif %}{title}"#);
    s.check(
        [&totals("1", "2"), &totals("1", "2")],
        Ok(["Record/Lead - One.flac", "Record/Two.flac"]),
    );
    // `single` itself disagrees (track_total 1 vs 2).
    s.check(
        [&totals("1", "1"), &totals("1", "2")],
        Err(&["track_total"]),
    );
    // `single` short-circuits before checking track_total on disc 2.
    s.check([&totals("1", "1"), &totals("2", "2")], Err(&["disc_total"]));

    // Different months in 2020: the `year` atom is true on both.
    setup(r#"{album}/{% if year == "2020" and track_number == "01" %}First - {% endif %}{title}"#)
        .check(
            [&[("date", "2020-01")], &[("date", "2020-02")]],
            Ok(["Record/First - One.flac", "Record/Two.flac"]),
        );

    let three = ["One", "Two", "Three"];
    let (live, rock, pop) = (("genre", "Live"), ("genre", "Rock"), ("genre", "Pop"));
    let intro = ("title", "Intro");
    // Track 01 short-circuits without reading genre; tracks 02 & 03 differ in genre but both
    // take the false branch.
    setup_of(
        &three,
        r#"{album}/{% if track_number == "01" or (genre == "Live" and title == "Encore") %}Special - {% endif %}{title}"#,
    )
    .check(
        [&[rock], &[live], &[rock]],
        Ok(["Record/Special - One.flac", "Record/Two.flac", "Record/Three.flac"]),
    );
    // The `and` sub-expression is false on both tracks even though genre differs;
    // only track_number selects the branch.
    setup(
        r#"{album}/{% if (genre == "Live" and title == "Encore") or track_number == "01" %}Special - {% endif %}{title}"#,
    )
    .check(
        [&[live], &[rock]],
        Ok(["Record/Special - One.flac", "Record/Two.flac"]),
    );
    // Track 01 is Intro (true); only 02 & 03 inspect genre, and neither is Intro (both false).
    setup_of(
        &three,
        r#"{album}/{% if (track_number == "01" or genre == "Live") and title == "Intro" %}Special - {% endif %}{title}"#,
    )
    .check(
        [&[intro, rock], &[live], &[pop]],
        Ok(["Record/Special - Intro.flac", "Record/Two.flac", "Record/Three.flac"]),
    );
    // Tracks 02 & 03 differ in genre and in outer predicate outcome, but their enclosing `and`
    // is false for both.
    setup_of(
        &three,
        r#"{album}/{% if ((track_number == "01" or genre == "Live") and title == "Intro") or track_number == "02" %}Hit - {% endif %}{title}"#,
    )
    .check(
        [&[intro], &[live], &[rock]],
        Ok(["Record/Hit - Intro.flac", "Record/Hit - Two.flac", "Record/Three.flac"]),
    );

    // The same album folder tag in both branches of a per-track condition: differing labels
    // would still split the album.
    setup(r#"{% if track_number == "01" %}{label}/Lead - {% else %}{label}/{% endif %}{title}"#)
        .check(
            [&[("label", "Sony")], &[("label", "Warner")]],
            Err(&["label"]),
        );
    // Not when they agree once cut to length.
    setup(
        r#"{% if track_number == "01" %}{label:4}/Lead - {% else %}{label:4}/{% endif %}{title}"#,
    )
    .check(
        [&[("label", "Sony US")], &[("label", "Sony UK")]],
        Ok(["Sony/Lead - One.flac", "Sony/Two.flac"]),
    );
    // A label only one track has is named, even where the other's folder has that text.
    setup(
        r#"{% if track_number == "01" %}Indie<{disc_number}-{label}>/Lead - {% else %}{label}/{% endif %}{title}"#,
    )
    .check(
        [
            &[("disc_total", "1")],
            &[("disc_total", "1"), ("label", "Indie")],
        ],
        Err(&["label"]),
    );

    // Albums that agree once cut are still two, so the index doesn't split one folder into
    // two Library albums.
    setup("{album:6}/{title}").check(
        [&[("album", "Record US")], &[("album", "Record UK")]],
        Err(&["album"]),
    );
    // Totals that differ are named even when track 1 hides the optional part as a single.
    setup("{album}/<{track_number} of {track_total} - >{title}").check(
        [&totals("1", "1"), &totals("1", "2")],
        Err(&["track_total"]),
    );
}

// Needs attention names the tags an indexed Inbox album lacks in the branch it
// takes, and a required date that has no year to use.
// Bugs caught: 0, False positives: 0
#[test]
fn needs_attention_follows_the_selected_branch() {
    let attention = |s: &Setup| {
        let ls = s.lib.library_setup().unwrap();
        let tmpl = ls.template().unwrap();
        let required = import::required_kinds(&ls.rules, Some(&tmpl));
        let refs: Vec<&str> = required.iter().map(String::as_str).collect();
        let splitter = ls.rules.splitter();
        let albums = s
            .lib
            .albums_and_tracks(
                Collection::Inbox,
                &[],
                &[],
                &splitter,
                &refs,
                None,
                Some(&tmpl),
            )
            .unwrap();
        let attention = albums[0].0.attention.clone().expect("needs attention");
        (required, attention)
    };
    let album_artist = "album_artist".to_string();
    let s = setup(
        r#"{% if collection == "Soundtracks" %}{collection}/{album}{% else %}{album_artist}/{album}{% endif %}/{title}"#,
    );
    let (required, att) = attention(&s);
    assert!(!required.contains(&album_artist));
    assert!(att.missing.contains(&album_artist), "{att:?}");

    // `date` is required and `{year}` used: an unparseable date on disk is named
    // (never `missing: []` with `tracks: 1`).
    let date = "date".to_string();
    let s = setup(r#"{% if collection %}{collection}/{% endif %}{year}/{album}/{title}"#);
    let mut ls = s.lib.library_setup().unwrap();
    ls.rules.required_tags = vec![date.clone()];
    s.lib.set_library_setup(ls).unwrap();
    date_and_rescan(&s, ["03.05.99", "2020"]);
    let (required, att) = attention(&s);
    assert!(required.contains(&date));
    assert_eq!(att.tracks, 1, "{att:?}");
    assert!(att.missing.contains(&date), "{att:?}");
}

// Bugs caught: 2, False positives: 0
#[test]
fn custom_tags_end_to_end_scan_coverage_import_and_appearance() {
    use coversync_core::rules::{CustomTag, CustomTagScope};

    let s = setup("{album_artist}/{album}/<{track_number} - >{title}");
    let dir = s.root.parent().unwrap().to_path_buf();
    let inbox_dir = dir.join("Inbox/Record");
    // Write a raw Vorbis comment `SERIES=Macross` BEFORE `series` is registered as a custom tag.
    for n in [1, 2] {
        let p = inbox_dir.join(format!("{n}.flac"));
        tags::write(
            &p,
            &[("series", "Macross".to_string())],
            &[CustomTag {
                id: "series".into(),
                label: "Series".into(),
                scope: CustomTagScope::Album,
            }],
        )
        .unwrap();
    }
    rescan(&s);
    // Not configured yet, so `series` isn't in coverage or indexed values.
    let cov_before = s.lib.tag_coverage().unwrap();
    assert!(!cov_before.kinds.iter().any(|k| k.id == "series"));

    // Configure `series` (Album) + `mood_note` (Track) and a folder structure using `{series}`.
    let mut ls = s.lib.library_setup().unwrap();
    ls.rules.custom_tags = vec![
        CustomTag {
            id: "series".into(),
            label: "Series".into(),
            scope: CustomTagScope::Album,
        },
        CustomTag {
            id: "mood_note".into(),
            label: "Mood note".into(),
            scope: CustomTagScope::Track,
        },
    ];
    ls.rules.required_tags = vec!["series".into()];
    ls.structure = "{% if series %}{series}/{% endif %}{album}/<{track_number} - >{title}".into();
    let ls = ls.normalize().unwrap();
    let saved = s.lib.set_library_setup(ls.clone()).unwrap();
    assert_eq!(saved.rules.required_tags, ["series"]);
    assert_eq!(
        s.lib.library_setup().unwrap().rules.required_tags,
        ["series"]
    );

    // Rescan without modifying file mtimes: other custom tags force a re-read.
    rescan(&s);
    let cov_after = s.lib.tag_coverage().unwrap();
    assert_eq!(cov_after.tracks, 2);
    assert_eq!(
        cov_after
            .kinds
            .iter()
            .find(|k| k.id == "series")
            .map(|k| k.tracks),
        Some(2)
    );
    assert_eq!(
        cov_after
            .kinds
            .iter()
            .find(|k| k.id == "mood_note")
            .map(|k| k.tracks),
        Some(0)
    );

    // Import places the album under `Macross/Record/...`.
    let plan = s.plan([&[], &[]]);
    assert!(plan.ready(), "{plan:?}");
    assert_eq!(
        s.dests(&plan),
        [
            "Macross/Record/01 - One.flac",
            "Macross/Record/02 - Two.flac"
        ]
    );
    let done = s.import(Edits::new());
    assert_eq!(done.files, 2);
    assert!(s.root.join("Macross/Record/01 - One.flac").exists());
    assert!(s.root.join("Macross/Record/02 - Two.flac").exists());

    // A device's own structure can use custom tags.
    let dev_sync = coversync_core::sync::DeviceSync {
        version: 1,
        settings: coversync_core::sync::DeviceSettings {
            structure: Some("Custom/{series}/{title}".into()),
            ..Default::default()
        },
    };
    let template = || {
        let rules = s.lib.library_setup().unwrap().rules;
        dev_sync.settings.template(&rules)
    };
    let catalog = s.lib.sync_catalog(true).unwrap().unwrap();
    assert_eq!(
        coversync_core::sync::device_paths(catalog, &dev_sync, template().unwrap())
            .files
            .iter()
            .map(|f| f.path.as_str())
            .collect::<Vec<_>>(),
        ["Custom/Macross/One.flac", "Custom/Macross/Two.flac"]
    );

    // Appearance accepts `series` in its sort and filter lists.
    s.lib
        .set_appearance(coversync_core::appearance::AppearanceSetup {
            sort_tabs: vec!["series".into(), "album_artist".into()],
            filter_tags: vec!["genre".into(), "series".into()],
            cover_size: 176,
        })
        .unwrap();

    // Removing `series` from custom tags prunes Appearance, drops it on rescan,
    // and leaves a device's structure that uses it an error naming it.
    let mut stripped = ls;
    stripped.rules.custom_tags.retain(|t| t.id != "series");
    stripped.rules.required_tags.clear();
    stripped.structure = "{album}/<{track_number} - >{title}".into();
    s.lib
        .set_library_setup(stripped.normalize().unwrap())
        .unwrap();
    rescan(&s);
    let cov_stripped = s.lib.tag_coverage().unwrap();
    assert!(!cov_stripped.kinds.iter().any(|k| k.id == "series"));
    let pruned = s.lib.appearance().unwrap();
    assert_eq!(pruned.sort_tabs, ["album_artist"]);
    assert_eq!(pruned.filter_tags, ["genre"]);
    let error = template().unwrap_err().to_string();
    assert!(error.contains("{series}"), "{error}");
}

// Bugs caught: 0, False positives: 0
#[test]
fn import_plan_refuses_structure_that_splits_album_across_folders() {
    let s = setup("{artist}/{album}/{title}");
    let plan = s.plan([&[("artist", "Alice")], &[("artist", "Bob")]]);
    assert!(!plan.ready());
    assert!(
        plan.problems
            .iter()
            .any(|p| p.contains("split this album across 2 folders")),
        "{:?}",
        plan.problems
    );

    // Multi-disc subfolders share one album directory and remain allowed.
    let discs = setup("{album}/Disc {disc_number}/{title}");
    let ok = discs.plan([&[("disc_number", "1")], &[("disc_number", "2")]]);
    assert!(ok.ready(), "{ok:?}");
}
