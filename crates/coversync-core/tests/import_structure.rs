//! What an import plan makes of a folder structure with optional parts, on
//! real (tiny) audio files: which values have to agree across an album.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use coversync_core::cover::CoverCache;
use coversync_core::import::{self, Edits, ImportPlan};
use coversync_core::scan::{self, Progress};
use coversync_core::substitute::Substitution;
use coversync_core::{
    Collection, HiddenStats, InboxSetup, IngestMode, Library, LibrarySetup, TagEdit, tags,
};

struct Setup {
    root: PathBuf,
    lib: Library,
    album: String,
    /// The album's two tracks' ids, in order.
    tracks: [i64; 2],
}

/// An Inbox album "Record" of two tracks, One and Two, numbered 1 and 2,
/// and a Library folder with `structure`.
fn setup(name: &str, structure: &str) -> Setup {
    let dir =
        std::env::temp_dir().join(format!("coversync-structure-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    for sub in ["Inbox", "Lib", "cache"] {
        fs::create_dir_all(dir.join(sub)).unwrap();
    }
    let dir = dir.canonicalize().unwrap();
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
    for (n, title) in [(1, "One"), (2, "Two")] {
        track(&inbox.join(format!("Record/{n}.flac")), title, n);
    }
    let covers = CoverCache::new(dir.join("cache")).unwrap();
    let roots = [
        (inbox, Collection::Inbox),
        (root.clone(), Collection::Library),
    ];
    scan::scan(&lib, &covers, &roots, &Progress::default()).unwrap();
    let album = lib
        .albums(
            Collection::Inbox,
            &[],
            &[],
            &coversync_core::split::Splitter::default(),
            &[],
            None,
        )
        .unwrap()[0]
        .id
        .clone();
    let detail = lib.album(&album).unwrap().unwrap();
    let ids: Vec<i64> = detail.tracks.iter().map(|t| t.id).collect();
    Setup {
        root,
        lib,
        album,
        tracks: [ids[0], ids[1]],
    }
}

/// A tiny FLAC tagged with `title`, album "Record" and track `n`.
fn track(path: &Path, title: &str, n: u32) {
    flac(path, &[]);
    let edit = TagEdit {
        title: Some(title.into()),
        album: Some("Record".into()),
        track_no: Some(n.to_string()),
        ..Default::default()
    };
    tags::write(path, &edit).unwrap();
}

impl Setup {
    /// The plan with each track's `edits`.
    fn plan(&self, edits: [&[(&str, &str)]; 2]) -> ImportPlan {
        let edits: Edits = self
            .tracks
            .iter()
            .zip(edits)
            .map(|(id, pairs)| {
                let values: HashMap<String, String> = pairs
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect();
                (*id, values)
            })
            .collect();
        import::plan(&self.lib, &self.album, &edits, None).unwrap()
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

#[test]
fn a_date_with_no_year_leaves_a_required_year_unplaced() {
    // As another tagger can leave it: a typed one would be refused.
    let undated = |s: &Setup| {
        use lofty::prelude::*;
        for n in [1, 2] {
            let path = s
                .root
                .parent()
                .unwrap()
                .join(format!("Inbox/Record/{n}.flac"));
            let mut file = lofty::read_from_path(&path).unwrap();
            let tag = file.primary_tag_mut().unwrap();
            tag.insert_text(lofty::tag::ItemKey::RecordingDate, "03.05.99".into());
            file.save_to_path(&path, lofty::config::WriteOptions::default())
                .unwrap();
        }
        rescan(s);
    };
    let s = setup("no-year", "{year}/{album}/{title}");
    undated(&s);
    let plan = s.plan([&[], &[]]);
    assert!(!plan.ready());
    // The dialog offers the date to fill in again.
    assert_eq!(plan.failing, ["date"]);
    assert_eq!(
        plan.problems,
        ["Date \"03.05.99\" doesn't contain a 4-digit year for {year} in the folder structure."]
    );
    // Optional, it's left out.
    let s = setup("no-year-optional", "{album}< ({year})>/{title}");
    undated(&s);
    let plan = s.plan([&[], &[]]);
    assert!(plan.ready(), "{:?}", plan.problems);
    assert_eq!(s.dests(&plan), ["Record/One.flac", "Record/Two.flac"]);
}

#[test]
fn optional_album_wide_values_have_to_agree() {
    let s = setup("wide", "{album}< ({genre})>/<{track_number} - >{title}");
    // Not required: an album without a genre goes in one folder.
    let plan = s.plan([&[], &[]]);
    assert!(plan.failing.is_empty() && plan.disagree.is_empty());
    assert_eq!(
        s.dests(&plan),
        ["Record/01 - One.flac", "Record/02 - Two.flac"]
    );
    let plan = s.plan([&[("genre", "Rock")], &[("genre", "Rock")]]);
    assert!(plan.disagree.is_empty());
    assert_eq!(
        s.dests(&plan),
        ["Record (Rock)/01 - One.flac", "Record (Rock)/02 - Two.flac"]
    );
    // Two genres, or one on one track only, would split the album.
    for edits in [
        [&[("genre", "Rock")][..], &[("genre", "Pop")][..]],
        [&[("genre", "Rock")], &[]],
    ] {
        let plan = s.plan(edits);
        assert_eq!(plan.disagree, ["genre"], "{edits:?}");
        assert!(!plan.ready());
    }
}

#[test]
fn values_only_in_parts_every_track_leaves_out_needn_t_agree() {
    let s = setup(
        "left-out",
        "{album}< ({genre} {label})>/<{track_number} - >{title}",
    );
    // No track has a label: the part goes on both, whatever their genres.
    let plan = s.plan([&[("genre", "Rock")], &[("genre", "Pop")]]);
    assert!(plan.disagree.is_empty(), "{:?}", plan.disagree);
    assert_eq!(
        s.dests(&plan),
        ["Record/01 - One.flac", "Record/02 - Two.flac"]
    );
    // A label on one track keeps the part there: then they differ.
    let plan = s.plan([&[("genre", "Rock"), ("label", "L")], &[("genre", "Rock")]]);
    assert_eq!(plan.disagree, ["label"]);
}

#[test]
fn an_albums_discs_have_to_count_alike() {
    let s = setup(
        "discs",
        "{album}/<{disc_number}-><{track_number} - >{title}",
    );
    let disc = |n: &'static str, total: &'static str| -> [(&'static str, &'static str); 2] {
        [("disc_number", n), ("disc_total", total)]
    };
    // Totals spelt differently but the same: one disc, no disc numbers.
    let plan = s.plan([&disc("1", "1"), &disc("1", "01")]);
    assert!(plan.disagree.is_empty(), "{:?}", plan.disagree);
    assert_eq!(
        s.dests(&plan),
        ["Record/01 - One.flac", "Record/02 - Two.flac"]
    );
    // Two discs: both numbered.
    let plan = s.plan([&disc("1", "2"), &disc("2", "2")]);
    assert!(plan.disagree.is_empty(), "{:?}", plan.disagree);
    assert_eq!(
        s.dests(&plan),
        ["Record/1-01 - One.flac", "Record/2-02 - Two.flac"]
    );
    // "1 of 1" and "2 of 2", as separate totals or in the disc numbers
    // alone: the first disc would go without its number.
    for edits in [
        [disc("1", "1"), disc("2", "2")],
        [disc("1/1", ""), disc("2/2", "")],
    ] {
        let plan = s.plan([&edits[0], &edits[1]]);
        assert_eq!(plan.disagree, ["disc_total"], "{edits:?}");
    }
}

/// The import dialog lists each problem once, and can't show two equal lines:
/// one wrong value for the album is one line, and one for a track names it.
// Bugs caught: 0, False positives: 0
#[test]
fn a_wrong_value_is_reported_once() {
    let s = setup("wrong-values", "{album}/{disc_number}-{title}");
    let retag = |track_no: &str| {
        for n in [1, 2] {
            let path = s
                .root
                .parent()
                .unwrap()
                .join(format!("Inbox/Record/{n}.flac"));
            let edit = TagEdit {
                track_no: Some(track_no.into()),
                disc_no: Some(n.to_string()),
                ..Default::default()
            };
            tags::write(&path, &edit).unwrap();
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
    let s = setup("split", "{album_artist}/{album}/<{track_number} - >{title}");
    let inbox = s.root.parent().unwrap().join("Inbox/Record");
    for (n, artist) in [(1, "Ado feat. Eve"), (2, "Rin (CV. Riho)")] {
        let edit = TagEdit {
            artist: Some(artist.into()),
            album_artist: Some("Ado feat. Eve".into()),
            ..Default::default()
        };
        tags::write(&inbox.join(format!("{n}.flac")), &edit).unwrap();
    }
    let plan = s.plan([&[], &[]]);
    assert_eq!(plan.split, ["artist", "album_artist"]);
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
    // What's typed in the dialog stays as typed.
    let plan = s.plan([&[("artist", "Ado feat. Eve")], &[("artist", "Rin")]]);
    assert_eq!(plan.split, ["album_artist"]);

    // The copies get the names split.
    let covers = CoverCache::new(s.root.parent().unwrap().join("cache")).unwrap();
    let done = import::execute(
        &s.lib,
        &covers,
        &s.album,
        &Edits::new(),
        None,
        &Progress::default(),
    )
    .unwrap();
    assert_eq!(done.files, 2);
    let copy = |name: &str| tags::read_kinds(&s.root.join("Ado/Record").join(name), false).unwrap();
    assert_eq!(copy("01 - One.flac").values["artist"], "Ado;Eve");
    assert_eq!(copy("02 - Two.flac").values["artist"], "Rin;Riho");
    assert_eq!(copy("02 - Two.flac").values["album_artist"], "Ado;Eve");
}

#[test]
fn tracks_need_only_the_first_album_artist_alike() {
    let s = setup("first", "{album_artist}/{album}/<{track_number} - >{title}");
    let inbox = s.root.parent().unwrap().join("Inbox/Record");
    for (n, credit) in [(1, "Ado;Eve"), (2, "Ado;Rin")] {
        let edit = TagEdit {
            album_artist: Some(credit.into()),
            ..Default::default()
        };
        tags::write(&inbox.join(format!("{n}.flac")), &edit).unwrap();
    }
    let plan = s.plan([&[], &[]]);
    assert!(plan.disagree.is_empty(), "{:?}", plan.disagree);
    assert_eq!(
        s.dests(&plan),
        ["Ado/Record/01 - One.flac", "Ado/Record/02 - Two.flac"]
    );
    // Not when the first differs.
    let plan = s.plan([&[], &[("album_artist", "Eve;Ado")]]);
    assert_eq!(plan.disagree, ["album_artist"]);
}

#[test]
fn substitutions_change_tags_on_import_once_names_are_split() {
    let s = setup(
        "substitute",
        "{album_artist}/{album}/<{track_number} - >{title}",
    );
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
        let edit = TagEdit {
            title: Some(title.into()),
            artist: Some("Ado feat. Eve".into()),
            album_artist: Some("Ado".into()),
            ..Default::default()
        };
        tags::write(&inbox.join(format!("{n}.flac")), &edit).unwrap();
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

    let covers = CoverCache::new(s.root.parent().unwrap().join("cache")).unwrap();
    import::execute(
        &s.lib,
        &covers,
        &s.album,
        &Edits::new(),
        None,
        &Progress::default(),
    )
    .unwrap();
    let copy = tags::read_kinds(&s.root.join("ADO/Record/01 - One.flac"), false).unwrap();
    assert_eq!(copy.values["title"], "One");
    assert_eq!(copy.values["artist"], "ADO;Eve");
    assert_eq!(copy.values["album_artist"], "ADO");
}

#[test]
fn a_collection_picked_on_import_is_a_folder_and_none_is_none() {
    let s = setup(
        "collection",
        "{collection}/{album}/<{track_number} - >{title}",
    );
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

    let covers = CoverCache::new(s.root.parent().unwrap().join("cache")).unwrap();
    let edits: Edits = s
        .tracks
        .iter()
        .map(|id| (*id, HashMap::from([("collection".into(), "Saga".into())])))
        .collect();
    // A read-only original still takes its tags, in a copy coversync can
    // edit again.
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    #[cfg(unix)]
    fs::set_permissions(
        s.root.parent().unwrap().join("Inbox/Record/2.flac"),
        fs::Permissions::from_mode(0o444),
    )
    .unwrap();
    import::execute(
        &s.lib,
        &covers,
        &s.album,
        &edits,
        None,
        &Progress::default(),
    )
    .unwrap();
    let path = s.root.join("Saga/Record/02 - Two.flac");
    let copy = tags::read_kinds(&path, false).unwrap();
    assert_eq!(copy.values["collection"], "Saga");
    #[cfg(unix)]
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o644
    );
}

#[test]
fn an_undone_import_leaves_the_library_and_shows_in_the_inbox_again() {
    let s = setup("undo", "{collection}/{album}/<{track_number} - >{title}");
    let dir = s.root.parent().unwrap().to_path_buf();
    let covers = CoverCache::new(dir.join("cache")).unwrap();
    let edits: Edits = s
        .tracks
        .iter()
        .map(|id| (*id, HashMap::from([("collection".into(), "Saga".into())])))
        .collect();
    let progress = Progress::default();
    let done = import::execute(&s.lib, &covers, &s.album, &edits, None, &progress).unwrap();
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
    let err = import::undo(&s.lib, &covers, &done.album_id, &progress)
        .unwrap_err()
        .to_string();
    assert!(err.contains("only copy"), "{err}");
    assert!(s.root.join("Saga/Record/01 - One.flac").exists());
    fs::rename(&aside, &original).unwrap();

    let undone = import::undo(&s.lib, &covers, &done.album_id, &progress).unwrap();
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
    assert!(import::undo(&s.lib, &covers, &done.album_id, &progress).is_err());
}

/// Imports the album in Move mode, with a trash folder at `trash`.
fn move_import(s: &Setup, covers: &CoverCache, trash: &Path) -> import::ImportResult {
    let mut inbox = s.lib.inbox_setup().unwrap();
    inbox.ingest = IngestMode::Move;
    inbox.trash = Some(trash.display().to_string());
    s.lib.set_inbox_setup(inbox).unwrap();
    let progress = Progress::default();
    import::execute(&s.lib, covers, &s.album, &Edits::new(), None, &progress).unwrap()
}

// A Move import's originals wait in the trash folder, and undoing it puts
// them back as they were, their cover with them.
// Bugs caught: 0, False positives: 0
#[test]
fn an_undone_move_brings_the_originals_back_from_the_trash() {
    let s = setup("undo-move", "{album}/<{track_number} - >{title}");
    let dir = s.root.parent().unwrap().to_path_buf();
    let covers = CoverCache::new(dir.join("cache")).unwrap();
    let progress = Progress::default();
    let (inbox, trash) = (dir.join("Inbox/Record"), dir.join("Trash"));
    image::RgbImage::new(8, 8)
        .save(inbox.join("cover.png"))
        .unwrap();
    // Covers are looked for again once a track has changed.
    touch_and_rescan(&s, [1_500_000_000, 1_600_000_000]);
    assert!(s.lib.cover_source(&s.album).unwrap().is_some());
    let was = fs::read(inbox.join("1.flac")).unwrap();

    let done = move_import(&s, &covers, &trash);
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
        let err = import::undo(&s.lib, &covers, &done.album_id, &progress).unwrap_err();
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

    let undone = import::undo(&s.lib, &covers, &done.album_id, &progress).unwrap();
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
    let s = setup("undo-move-again", "{album}/<{track_number} - >{title}");
    let dir = s.root.parent().unwrap().to_path_buf();
    let covers = CoverCache::new(dir.join("cache")).unwrap();
    let progress = Progress::default();
    // Two discs, and a file takes the place of the second's folder.
    let inbox = dir.join("Inbox/Record");
    for n in [1, 2] {
        fs::create_dir(inbox.join(format!("CD{n}"))).unwrap();
        let name = format!("{n}.flac");
        fs::rename(inbox.join(&name), inbox.join(format!("CD{n}/{name}"))).unwrap();
    }
    rescan(&s);
    let done = move_import(&s, &covers, &dir.join("Trash"));
    fs::remove_dir(inbox.join("CD2")).unwrap();
    fs::write(inbox.join("CD2"), "in the way").unwrap();
    let undo = || import::undo(&s.lib, &covers, &done.album_id, &progress);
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
    let s = setup("move-no-trash", "{album}/<{track_number} - >{title}");
    let dir = s.root.parent().unwrap().to_path_buf();
    let covers = CoverCache::new(dir.join("cache")).unwrap();
    let done = move_import(&s, &covers, &dir.join("Unmounted/Trash"));
    assert_eq!(done.mode, IngestMode::Copy);
    let why = done.not_moved.expect("says why");
    assert!(why.contains("Unmounted"), "{why}");
    assert!(dir.join("Inbox/Record/1.flac").exists());
    assert_eq!(s.lib.hidden_stats().unwrap().files, 2);
    assert!(s.lib.album(&done.album_id).unwrap().unwrap().undo_import);
}

/// A mono 8 kHz WAV of a second's ramp: 16-bit samples, or 32-bit floats
/// FLAC can't hold.
fn wav(path: &Path, float: bool) {
    let (format, bits) = if float { (3u16, 32u16) } else { (1, 16) };
    let data: Vec<u8> = (0..8000u32)
        .flat_map(|i| match float {
            true => (i as f32 / 8000.0 + 0.000_01).to_le_bytes().to_vec(),
            false => ((i % 2000) as i16 * 16).to_le_bytes().to_vec(),
        })
        .collect();
    let mut b = Vec::new();
    b.extend(b"RIFF");
    b.extend((4 + 24 + 8 + data.len() as u32).to_le_bytes());
    b.extend(b"WAVEfmt ");
    b.extend(16u32.to_le_bytes());
    b.extend(format.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(8000u32.to_le_bytes());
    b.extend((8000 * u32::from(bits) / 8).to_le_bytes());
    b.extend((bits / 8).to_le_bytes());
    b.extend(bits.to_le_bytes());
    b.extend(b"data");
    b.extend((data.len() as u32).to_le_bytes());
    b.extend(data);
    fs::write(path, b).unwrap();
}

#[test]
fn lossless_audio_that_isnt_flac_is_converted_with_its_tags() {
    if !coversync_core::transcode::available() {
        eprintln!("ffmpeg isn't installed: skipped");
        return;
    }
    let s = setup("convert", "{collection}/{album}/<{track_number} - >{title}");
    let inbox = s.root.parent().unwrap().join("Inbox/Record");
    fs::remove_file(inbox.join("2.flac")).unwrap();
    wav(&inbox.join("2.wav"), false);
    let wv = inbox.join("3.wv");
    fs::write(&wv, include_bytes!("fixtures/silence.wv")).unwrap();
    for (n, path) in [(2, &inbox.join("2.wav")), (3, &wv)] {
        let edit = TagEdit {
            title: Some(format!("Track {n}")),
            album: Some("Record".into()),
            track_no: Some(n.to_string()),
            ..Default::default()
        };
        if n == 2 {
            // The album's collection (the WavPack gets it from autofill),
            // and a BPM ID3v2 holds as an integer.
            let kinds = [
                ("collection", "Saga".to_string()),
                ("bpm", "120".to_string()),
            ];
            tags::write_with_kinds(path, &edit, &kinds).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(path, fs::Permissions::from_mode(0o640)).unwrap();
            }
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

    let covers = CoverCache::new(s.root.parent().unwrap().join("cache")).unwrap();
    import::execute(
        &s.lib,
        &covers,
        &s.album,
        &Edits::new(),
        None,
        &Progress::default(),
    )
    .unwrap();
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
        let read = tags::read_kinds(&path, true).unwrap();
        assert_eq!(read.values["title"], title);
        assert_eq!(read.values["collection"], "Saga");
        if name.starts_with("02") {
            assert_eq!(read.values["bpm"], "120");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = fs::metadata(&path).unwrap().permissions().mode();
                assert_eq!(mode & 0o777, 0o640);
            }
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
    let s = setup("float", "{album}/<{track_number} - >{title}");
    let inbox = s.root.parent().unwrap().join("Inbox/Record");
    fs::remove_file(inbox.join("2.flac")).unwrap();
    wav(&inbox.join("2.wav"), true);
    let edit = TagEdit {
        title: Some("Two".into()),
        album: Some("Record".into()),
        track_no: Some("2".into()),
        ..Default::default()
    };
    tags::write(&inbox.join("2.wav"), &edit).unwrap();
    rescan(&s);
    let covers = CoverCache::new(s.root.parent().unwrap().join("cache")).unwrap();
    let refused = import::execute(
        &s.lib,
        &covers,
        &s.album,
        &Edits::new(),
        None,
        &Progress::default(),
    )
    .unwrap_err()
    .to_string();
    assert!(refused.contains("losslessly"), "{refused}");
    // Nothing is left: no copy, no conversion.
    let left = fs::read_dir(s.root.join("Record")).map_or(0, |d| d.count());
    assert_eq!(left, 0);
}

#[test]
fn no_phrases_split_nothing() {
    let s = setup("no-split", "{album}/<{track_number} - >{title}");
    let mut setup = s.lib.library_setup().unwrap();
    setup.rules.split_at.clear();
    s.lib.set_library_setup(setup).unwrap();
    let inbox = s.root.parent().unwrap().join("Inbox/Record");
    let edit = TagEdit {
        artist: Some("Ado feat. Eve".into()),
        ..Default::default()
    };
    tags::write(&inbox.join("1.flac"), &edit).unwrap();
    let plan = s.plan([&[], &[]]);
    assert!(plan.split.is_empty());
    assert!(!plan.tracks[0].autofilled.contains_key("artist"));
}

#[test]
fn an_album_artist_autofill_fills_from_the_artist_is_split_too() {
    let s = setup(
        "split-filled",
        "{album_artist}/{album}/<{track_number} - >{title}",
    );
    let inbox = s.root.parent().unwrap().join("Inbox/Record");
    for n in [1, 2] {
        let edit = TagEdit {
            artist: Some("Ado feat. Eve".into()),
            ..Default::default()
        };
        tags::write(&inbox.join(format!("{n}.flac")), &edit).unwrap();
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
}

// Bugs caught: 0, False positives: 0
#[test]
fn autofill_leaves_a_date_that_cant_be_read_to_the_user() {
    let mut s = setup("unreadable-date", "{album}/<{track_number} - >{title}");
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
        mp3.extend(include_bytes!("fixtures/silence.mp3"));
        fs::write(inbox.join(format!("{n}.mp3")), mp3).unwrap();
        fs::remove_file(inbox.join(format!("{n}.flac"))).unwrap();
    }
    rescan(&s);
    let ids: Vec<i64> = s.lib.album(&s.album).unwrap().unwrap().tracks[..]
        .iter()
        .map(|t| t.id)
        .collect();
    s.tracks = [ids[0], ids[1]];

    // Not the other track's date, nor the folder's year.
    let plan = s.plan([&[], &[]]);
    assert!(plan.ready(), "{:?}", plan.problems);
    assert!(!plan.tracks[0].autofilled.contains_key("date"));
    assert_eq!(plan.tracks[0].unreadable, ["date"]);
    let plan = s.plan([&[("date", "2010-08-25")], &[]]);
    assert!(plan.ready(), "{:?}", plan.problems);

    let covers = CoverCache::new(s.root.parent().unwrap().join("cache")).unwrap();
    let progress = Progress::default();
    import::execute(&s.lib, &covers, &s.album, &Edits::new(), None, &progress).unwrap();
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
    let covers = CoverCache::new(dir.join("cache")).unwrap();
    let roots = [
        (dir.join("Inbox"), Collection::Inbox),
        (s.root.clone(), Collection::Library),
    ];
    scan::scan(&s.lib, &covers, &roots, &Progress::default()).unwrap();
}

#[test]
fn preserve_modification_date_keeps_the_albums_inbox_date() {
    let s = setup("keep-added", "{album}/<{track_number} - >{title}");
    touch_and_rescan(&s, [1_500_000_000, 1_600_000_000]);
    // The Inbox's date: its newest file's.
    let inbox_date = s.lib.album(&s.album).unwrap().unwrap().album.added_at;
    assert_eq!(inbox_date, 1_600_000_000);
    // Off: the import time.
    assert_eq!(s.plan([&[], &[]]).added, None);

    let mut inbox = s.lib.inbox_setup().unwrap();
    inbox.keep_added = true;
    s.lib.set_inbox_setup(inbox).unwrap();
    assert_eq!(s.plan([&[], &[]]).added, Some(inbox_date));
    let covers = CoverCache::new(s.root.parent().unwrap().join("cache")).unwrap();
    import::execute(
        &s.lib,
        &covers,
        &s.album,
        &Edits::new(),
        None,
        &Progress::default(),
    )
    .unwrap();
    let library = s
        .lib
        .albums(
            Collection::Library,
            &[],
            &[],
            &coversync_core::split::Splitter::default(),
            &[],
            None,
        )
        .unwrap();
    assert_eq!(library.len(), 1);
    assert_eq!(library[0].added_at, inbox_date);
    // A rescan keeps it.
    touch_and_rescan(&s, [1_500_000_000, 1_600_000_000]);
    let library = s
        .lib
        .albums(
            Collection::Library,
            &[],
            &[],
            &coversync_core::split::Splitter::default(),
            &[],
            None,
        )
        .unwrap();
    assert_eq!(library[0].added_at, inbox_date);
}

#[test]
fn without_it_an_import_is_added_when_it_happens() {
    let s = setup("import-time", "{album}/<{track_number} - >{title}");
    touch_and_rescan(&s, [1_500_000_000, 1_600_000_000]);
    let before = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let covers = CoverCache::new(s.root.parent().unwrap().join("cache")).unwrap();
    import::execute(
        &s.lib,
        &covers,
        &s.album,
        &Edits::new(),
        None,
        &Progress::default(),
    )
    .unwrap();
    let library = s
        .lib
        .albums(
            Collection::Library,
            &[],
            &[],
            &coversync_core::split::Splitter::default(),
            &[],
            None,
        )
        .unwrap();
    assert!(library[0].added_at >= before, "{}", library[0].added_at);
}

#[test]
fn with_no_inbox_date_it_falls_back_to_the_import_time() {
    let s = setup("keep-unknown", "{album}/<{track_number} - >{title}");
    touch_and_rescan(&s, [0, 0]);
    assert_eq!(s.lib.album(&s.album).unwrap().unwrap().album.added_at, 0);
    let mut inbox = s.lib.inbox_setup().unwrap();
    inbox.keep_added = true;
    s.lib.set_inbox_setup(inbox).unwrap();
    assert_eq!(s.plan([&[], &[]]).added, None);
    let before = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let covers = CoverCache::new(s.root.parent().unwrap().join("cache")).unwrap();
    import::execute(
        &s.lib,
        &covers,
        &s.album,
        &Edits::new(),
        None,
        &Progress::default(),
    )
    .unwrap();
    let library = s
        .lib
        .albums(
            Collection::Library,
            &[],
            &[],
            &coversync_core::split::Splitter::default(),
            &[],
            None,
        )
        .unwrap();
    assert!(library[0].added_at >= before, "{}", library[0].added_at);
}

/// A FLAC file with these Vorbis comments and a few bytes standing for its
/// audio.
fn flac(path: &Path, comments: &[&str]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut b = b"fLaC".to_vec();
    // STREAMINFO: 4096-sample blocks, 44.1 kHz, stereo, 16 bits, no samples.
    b.extend([
        0x00, 0x00, 0x00, 34, 0x10, 0x00, 0x10, 0x00, 0, 0, 0, 0, 0, 0,
    ]);
    let packed: u64 = (44100 << 44) | (1 << 41) | (15 << 36);
    b.extend(packed.to_be_bytes());
    b.extend([0u8; 16]);
    let mut block = Vec::new();
    let vendor = b"reference libFLAC 1.2.1 20070917";
    block.extend((vendor.len() as u32).to_le_bytes());
    block.extend(vendor);
    block.extend((comments.len() as u32).to_le_bytes());
    for c in comments {
        block.extend((c.len() as u32).to_le_bytes());
        block.extend(c.as_bytes());
    }
    b.push(0x80 | 4);
    b.extend(&(block.len() as u32).to_be_bytes()[1..]);
    b.extend(block);
    b.extend([0xFF, 0xF8, 0x69, 0x08, 0x00, 0x00, 0x00, 0x00]);
    fs::write(path, b).unwrap();
}

/// A FLAC file's vendor string and its Vorbis comments, as written.
fn comments(path: &Path) -> (String, Vec<(String, String)>) {
    use lofty::file::AudioFile;
    let mut f = fs::File::open(path).unwrap();
    let flac =
        lofty::flac::FlacFile::read_from(&mut f, lofty::config::ParseOptions::new()).unwrap();
    let tag = flac.vorbis_comments().unwrap();
    let items = tag
        .items()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    (tag.vendor().to_string(), items)
}

#[test]
fn an_import_keeps_the_tags_the_catalog_doesnt_know() {
    let dir = std::env::temp_dir().join(format!("coversync-unmapped-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    for sub in ["Inbox", "Lib", "cache"] {
        fs::create_dir_all(dir.join(sub)).unwrap();
    }
    let dir = dir.canonicalize().unwrap();
    let (inbox, root) = (dir.join("Inbox"), dir.join("Lib"));
    let lib = Library::open_in(&dir.join("state")).unwrap();
    lib.set_inbox_setup(InboxSetup {
        folder: Some(inbox.display().to_string()),
        ..Default::default()
    })
    .unwrap();
    lib.set_library_setup(LibrarySetup {
        folder: Some(root.display().to_string()),
        structure: "{album}/{track_number} - {title}".into(),
        ..Default::default()
    })
    .unwrap();
    // Multilingual titles and a rip's table of contents, as a ripper leaves them.
    flac(
        &inbox.join("Record/01.flac"),
        &[
            "TITLE=Bokura no LIVE",
            "TITLE_JP=僕らのLIVE",
            "ALBUM=Record",
            "ALBUM_JP=レコード",
            "TRACKNUMBER=01",
            "CDTOC=1+96+2D2B",
        ],
    );
    let source = inbox.join("Record/01.flac");
    let original = fs::read(&source).unwrap();
    let covers = CoverCache::new(dir.join("cache")).unwrap();
    let roots = [
        (inbox.clone(), Collection::Inbox),
        (root.clone(), Collection::Library),
    ];
    scan::scan(&lib, &covers, &roots, &Progress::default()).unwrap();
    let album = lib
        .albums(
            Collection::Inbox,
            &[],
            &[],
            &coversync_core::split::Splitter::default(),
            &[],
            None,
        )
        .unwrap()[0]
        .id
        .clone();
    let track = lib.album(&album).unwrap().unwrap().tracks[0].id;
    // An edit, so the copy's tags are written, not copied as they are.
    let edits: Edits = [(
        track,
        HashMap::from([("genre".to_string(), "Anime".to_string())]),
    )]
    .into();
    import::execute(&lib, &covers, &album, &edits, None, &Progress::default()).unwrap();
    let copies: Vec<PathBuf> = fs::read_dir(root.join("Record"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "flac"))
        .collect();
    assert_eq!(copies.len(), 1, "{copies:?}");
    let copy = &copies[0];
    let (vendor, items) = comments(copy);
    let has = |k: &str, v: &str| items.iter().any(|(a, b)| a == k && b == v);
    for (k, v) in [
        ("TITLE_JP", "僕らのLIVE"),
        ("ALBUM_JP", "レコード"),
        ("CDTOC", "1+96+2D2B"),
        ("GENRE", "Anime"),
        ("TITLE", "Bokura no LIVE"),
    ] {
        assert!(has(k, v), "{k}={v} missing from {items:?}");
    }
    assert_eq!(vendor, "reference libFLAC 1.2.1 20070917");
    assert!(!items.iter().any(|(k, _)| k == "ENCODER"), "{items:?}");
    // The original is untouched.
    assert_eq!(fs::read(&source).unwrap(), original);
    let _ = fs::remove_dir_all(&dir);
}

// Conditional folder structures only require and enforce agreement on the
// tags used by the branch an album actually takes (plus condition tags).
// Bugs caught: 0, False positives: 0
#[test]
fn conditional_structures_surface_branch_missing_tags_and_condition_disagreement() {
    let structure = r#"
{% if collection == "Soundtracks" %}
  {collection}/{album}
{% else %}
  {album_artist}/{album}
{% endif %}
/{title}
"#;
    let s = setup("conditional-plan", structure);

    // Soundtracks branch: album_artist is neither required nor checked for agreement.
    let ost = s.plan([
        &[
            ("collection", "Soundtracks"),
            ("album_artist", "Composer A"),
        ],
        &[
            ("collection", "Soundtracks"),
            ("album_artist", "Composer B"),
        ],
    ]);
    assert!(
        ost.ready(),
        "{:?} {:?} {:?}",
        ost.problems,
        ost.failing,
        ost.disagree
    );
    assert_eq!(
        ost.tracks[0].dest.as_deref(),
        Some(s.root.join("Soundtracks/Record/One.flac").to_str().unwrap())
    );

    // Else branch (no collection): album_artist is surfaced in `failing` and `kinds`
    // (not as a generic error banner) so the import dialog offers an input for it.
    let plain = s.plan([&[], &[]]);
    assert!(plain.problems.is_empty(), "{:?}", plain.problems);
    assert_eq!(plain.failing, ["album_artist"]);
    assert!(plain.kinds.iter().any(|k| k == "album_artist"));
    assert_eq!(plain.tracks[0].missing, ["album_artist"]);

    // Tracks disagreeing on the condition variable itself (`collection`) are flagged.
    let split_col = s.plan([
        &[("collection", "Soundtracks"), ("album_artist", "Band")],
        &[("album_artist", "Band")],
    ]);
    assert!(
        split_col.disagree.iter().any(|k| k == "collection"),
        "{:?}",
        split_col.disagree
    );
}

// Predicate disagreement catches multi-value splits (same first genre, different
// second genre), `single` flag disagreements (`track_total`), and ignores disc
// flags in branches no track takes; Needs attention matches branch requirements.
// Bugs caught: 0, False positives: 0
#[test]
fn predicate_agreement_and_needs_attention_follow_the_selected_branch() {
    let structure = r#"
{% if genre == "Rock" %}
  Rock/{album_artist}/{album}/{% if not single %}{track_number} - {% endif %}{title}
{% elif collection == "Untaken" %}
  {% if multi_disc %}{disc_number}-{% endif %}{album}/{title}
{% else %}
  Other/{album}/{% if not single %}{track_number} - {% endif %}{title}
{% endif %}
"#;
    let s = setup("pred-agreement", structure);
    // Use `; ` as separator so multi-value genres split.
    let mut ls = s.lib.library_setup().unwrap();
    ls.rules.separator = "; ".into();
    s.lib.set_library_setup(ls).unwrap();

    // Same first genre ("Pop"), different second genre ("Rock" vs "Jazz"):
    // tracks take different branches -> must flag `genre`.
    let split_genre = s.plan([
        &[("genre", "Pop; Rock"), ("album_artist", "Band")],
        &[("genre", "Pop; Jazz"), ("album_artist", "Band")],
    ]);
    assert!(
        split_genre.disagree.iter().any(|k| k == "genre"),
        "{:?}",
        split_genre.disagree
    );

    // Same disc_total=1, different track_total (1 vs 2) -> `single` disagrees -> flags `track_total`.
    let split_single = s.plan([
        &[("genre", "Jazz"), ("disc_total", "1"), ("track_total", "1")],
        &[("genre", "Jazz"), ("disc_total", "1"), ("track_total", "2")],
    ]);
    assert!(
        split_single.disagree.iter().any(|k| k == "track_total"),
        "{:?}",
        split_single.disagree
    );
    assert!(
        !split_single.disagree.iter().any(|k| k == "disc_total"),
        "{:?}",
        split_single.disagree
    );

    // `multi_disc` only appears in the untaken `collection == "Untaken"` branch:
    // differing disc_total (when `single` isn't affected: track_total=2 on both) doesn't spuriously block.
    let untaken_disc = s.plan([
        &[("genre", "Jazz"), ("disc_total", "1"), ("track_total", "2")],
        &[("genre", "Jazz"), ("disc_total", "2"), ("track_total", "2")],
    ]);
    assert!(
        untaken_disc.disagree.is_empty(),
        "{:?}",
        untaken_disc.disagree
    );

    // Needs attention: evaluate conditional branches against indexed Inbox tracks.
    let mut ls = s.lib.library_setup().unwrap();
    ls.structure =
        r#"{% if collection == "Soundtracks" %}{collection}/{album}{% else %}{album_artist}/{album}{% endif %}/{title}"#
            .into();
    s.lib.set_library_setup(ls.clone()).unwrap();
    let tmpl = ls.template().unwrap();
    let req = import::required_kinds(&ls);
    assert!(!req.iter().any(|k| k == "album_artist"));
    let req_refs: Vec<&str> = req.iter().map(String::as_str).collect();
    let albums = s
        .lib
        .albums_and_tracks(
            Collection::Inbox,
            &[],
            &[],
            &ls.rules.splitter(),
            &req_refs,
            None,
            Some(&tmpl),
        )
        .unwrap();
    let att = albums[0].0.attention.as_ref().expect("needs album_artist");
    assert!(att.missing.contains(&"album_artist".to_string()), "{att:?}");
}

// Compound conditions attribute branch splits only to the atomic operands that
// actually differed across tracks, and Needs attention reports statically
// required tags that cannot satisfy `{year}` instead of returning empty missing.
// Bugs caught: 1, False positives: 2
#[test]
fn compound_condition_attribution_and_unparseable_year_attention() {
    // 1. `single or track_number == "01"` on a 2-track, 1-disc album: `single`
    // is false on both tracks; only `track_number` differs (allowed per track).
    let s1 = setup(
        "compound-single",
        r#"{album}/{% if single or track_number == "01" %}Lead - {% endif %}{title}"#,
    );
    let ok = s1.plan([
        &[("disc_total", "1"), ("track_total", "2")],
        &[("disc_total", "1"), ("track_total", "2")],
    ]);
    assert_eq!(s1.dests(&ok), ["Record/Lead - One.flac", "Record/Two.flac"]);
    assert!(ok.disagree.is_empty(), "{:?}", ok.disagree);
    assert!(
        ok.ready(),
        "{:?} {:?} {:?}",
        ok.problems,
        ok.failing,
        ok.disagree
    );

    // When `single` itself actually disagrees (track_total 1 vs 2), flag `track_total`.
    let bad_single = s1.plan([
        &[("disc_total", "1"), ("track_total", "1")],
        &[("disc_total", "1"), ("track_total", "2")],
    ]);
    assert_eq!(bad_single.disagree, ["track_total"]);

    // When one disc has disc_total=1, track_total=1 and another has disc_total=2, track_total=2,
    // `single` short-circuits before checking track_total on disc 2 -> flag only `disc_total`.
    let mixed_discs = s1.plan([
        &[("disc_total", "1"), ("track_total", "1")],
        &[("disc_total", "2"), ("track_total", "2")],
    ]);
    assert_eq!(mixed_discs.disagree, ["disc_total"]);

    // 2. `year == "2020" and track_number == "01"` where tracks have different
    // months in 2020: the `year` atom is true on both, so `date` is not flagged.
    let s2 = setup(
        "compound-year",
        r#"{album}/{% if year == "2020" and track_number == "01" %}First - {% endif %}{title}"#,
    );
    let same_year = s2.plan([&[("date", "2020-01")], &[("date", "2020-02")]]);
    assert_eq!(
        s2.dests(&same_year),
        ["Record/First - One.flac", "Record/Two.flac"]
    );
    assert!(same_year.disagree.is_empty(), "{:?}", same_year.disagree);
    assert!(same_year.ready(), "{:?}", same_year.problems);

    // 2b. `track_number == "01" or (genre == "Live" and title == "Encore")` with 3 tracks:
    // track 01 short-circuits without reading genre; tracks 02 & 03 differ in genre but both
    // take the false branch, so `genre` must not be flagged.
    let s2b = setup(
        "compound-shortcircuit",
        r#"{album}/{% if track_number == "01" or (genre == "Live" and title == "Encore") %}Special - {% endif %}{title}"#,
    );
    track(
        &s2b.root.parent().unwrap().join("Inbox/Record/3.flac"),
        "Three",
        3,
    );
    rescan(&s2b);
    let ids: Vec<i64> = s2b
        .lib
        .album(&s2b.album)
        .unwrap()
        .unwrap()
        .tracks
        .iter()
        .map(|t| t.id)
        .collect();
    let edits: Edits = [
        (ids[0], HashMap::from([("genre".into(), "Rock".into())])),
        (ids[1], HashMap::from([("genre".into(), "Live".into())])),
        (ids[2], HashMap::from([("genre".into(), "Rock".into())])),
    ]
    .into();
    let sc_plan = import::plan(&s2b.lib, &s2b.album, &edits, None).unwrap();
    assert_eq!(
        s2b.dests(&sc_plan),
        [
            "Record/Special - One.flac",
            "Record/Two.flac",
            "Record/Three.flac"
        ]
    );
    assert!(sc_plan.disagree.is_empty(), "{:?}", sc_plan.disagree);

    // 2c. `(genre == "Live" and title == "Encore") or track_number == "01"`:
    // the `and` sub-expression is false on both tracks even though genre differs;
    // only track_number selects the branch -> `genre` must not be flagged.
    let s2c = setup(
        "compound-false-and",
        r#"{album}/{% if (genre == "Live" and title == "Encore") or track_number == "01" %}Special - {% endif %}{title}"#,
    );
    let false_and = s2c.plan([&[("genre", "Live")], &[("genre", "Rock")]]);
    assert_eq!(
        s2c.dests(&false_and),
        ["Record/Special - One.flac", "Record/Two.flac"]
    );
    assert!(false_and.disagree.is_empty(), "{:?}", false_and.disagree);
    assert!(false_and.ready(), "{:?}", false_and.problems);

    // 2d. `(track_number == "01" or genre == "Live") and title == "Intro"` with 3 tracks:
    // track 01 is Intro (true); tracks 02 and 03 differ in genre and neither is Intro (both false).
    // Only 02 & 03 inspect genre and both take the false branch -> `genre` must not be flagged.
    let s2d = setup(
        "compound-inner-or",
        r#"{album}/{% if (track_number == "01" or genre == "Live") and title == "Intro" %}Special - {% endif %}{title}"#,
    );
    track(
        &s2d.root.parent().unwrap().join("Inbox/Record/3.flac"),
        "Three",
        3,
    );
    rescan(&s2d);
    let ids2d: Vec<i64> = s2d
        .lib
        .album(&s2d.album)
        .unwrap()
        .unwrap()
        .tracks
        .iter()
        .map(|t| t.id)
        .collect();
    let edits2d: Edits = [
        (
            ids2d[0],
            HashMap::from([
                ("title".into(), "Intro".into()),
                ("genre".into(), "Rock".into()),
            ]),
        ),
        (ids2d[1], HashMap::from([("genre".into(), "Live".into())])),
        (ids2d[2], HashMap::from([("genre".into(), "Pop".into())])),
    ]
    .into();
    let plan2d = import::plan(&s2d.lib, &s2d.album, &edits2d, None).unwrap();
    assert_eq!(
        s2d.dests(&plan2d),
        [
            "Record/Special - Intro.flac",
            "Record/Two.flac",
            "Record/Three.flac"
        ]
    );
    assert!(plan2d.disagree.is_empty(), "{:?}", plan2d.disagree);

    // 2e. Same album folder tag rendered in separate branches of a per-track condition:
    // differing `label` across branches must still be flagged so one album isn't split.
    let s2e = setup(
        "cross-branch-label",
        r#"{% if track_number == "01" %}{label}/Lead - {% else %}{label}/{% endif %}{title}"#,
    );
    let split_label = s2e.plan([&[("label", "Sony")], &[("label", "Warner")]]);
    assert_eq!(split_label.disagree, ["label"]);

    // 2f. Nested `((track_number == "01" or genre == "Live") and title == "Intro") or track_number == "02"`:
    // tracks 02 & 03 differ in genre and in outer predicate outcome, but their enclosing `and` is
    // false for both -> `genre` must not be flagged.
    let s2f = setup(
        "nested-parent-and",
        r#"{album}/{% if ((track_number == "01" or genre == "Live") and title == "Intro") or track_number == "02" %}Hit - {% endif %}{title}"#,
    );
    track(
        &s2f.root.parent().unwrap().join("Inbox/Record/3.flac"),
        "Three",
        3,
    );
    rescan(&s2f);
    let ids2f: Vec<i64> = s2f
        .lib
        .album(&s2f.album)
        .unwrap()
        .unwrap()
        .tracks
        .iter()
        .map(|t| t.id)
        .collect();
    let edits2f: Edits = [
        (ids2f[0], HashMap::from([("title".into(), "Intro".into())])),
        (ids2f[1], HashMap::from([("genre".into(), "Live".into())])),
        (ids2f[2], HashMap::from([("genre".into(), "Rock".into())])),
    ]
    .into();
    let plan2f = import::plan(&s2f.lib, &s2f.album, &edits2f, None).unwrap();
    assert_eq!(
        s2f.dests(&plan2f),
        [
            "Record/Hit - Intro.flac",
            "Record/Hit - Two.flac",
            "Record/Three.flac"
        ]
    );
    assert!(plan2f.disagree.is_empty(), "{:?}", plan2f.disagree);

    // 2g. Length-limited tag agreeing after truncation across branches (`Sony US` / `Sony UK` -> `Sony`),
    // and optional suppressed by single-disc rule (`Indie<{disc_number}-{label}>` vs `{label}`).
    let s2g = setup(
        "cross-branch-limit",
        r#"{% if track_number == "01" %}{label:4}/Lead - {% else %}{label:4}/{% endif %}{title}"#,
    );
    let same_prefix = s2g.plan([&[("label", "Sony US")], &[("label", "Sony UK")]]);
    assert!(
        same_prefix.disagree.is_empty(),
        "{:?}",
        same_prefix.disagree
    );
    let s2h = setup(
        "cross-branch-suppressed-opt",
        r#"{% if track_number == "01" %}Indie<{disc_number}-{label}>/Lead - {% else %}{label}/{% endif %}{title}"#,
    );
    let suppressed = s2h.plan([
        &[("disc_total", "1")],
        &[("disc_total", "1"), ("label", "Indie")],
    ]);
    assert!(suppressed.disagree.is_empty(), "{:?}", suppressed.disagree);

    // 2h. `{album:6}` still flags distinct album titles (`Record US` vs `Record UK`) so the index
    // doesn't split one folder into two Library albums; `<{track_number} of {track_total} - >`
    // flags disagreeing `track_total` (1 vs 2) even when track 1 hides the optional as a single.
    let s2i = setup("album-limit-split", "{album:6}/{title}");
    let album_split = s2i.plan([&[("album", "Record US")], &[("album", "Record UK")]]);
    assert_eq!(album_split.disagree, ["album"]);
    let s2j = setup(
        "opt-track-total",
        "{album}/<{track_number} of {track_total} - >{title}",
    );
    let opt_total = s2j.plan([
        &[("disc_total", "1"), ("track_total", "1")],
        &[("disc_total", "1"), ("track_total", "2")],
    ]);
    assert_eq!(opt_total.disagree, ["track_total"]);

    // 3. Needs attention: `date` is statically required AND `{year}` is used in a
    // conditional; an unparseable date ("03.05.99") on disk must appear in `att.missing`
    // (never `missing: []` with `tracks: 1`).
    let s3 = setup(
        "year-attention",
        r#"{% if collection %}{collection}/{% endif %}{year}/{album}/{title}"#,
    );
    let mut ls = s3.lib.library_setup().unwrap();
    ls.rules.required_tags = vec!["date".into()];
    s3.lib.set_library_setup(ls.clone()).unwrap();
    {
        use lofty::prelude::*;
        for (n, date) in [(1, "03.05.99"), (2, "2020")] {
            let path = s3
                .root
                .parent()
                .unwrap()
                .join(format!("Inbox/Record/{n}.flac"));
            let mut file = lofty::read_from_path(&path).unwrap();
            let tag = file.primary_tag_mut().unwrap();
            tag.insert_text(lofty::tag::ItemKey::RecordingDate, date.into());
            file.save_to_path(&path, lofty::config::WriteOptions::default())
                .unwrap();
        }
    }
    rescan(&s3);
    let tmpl = ls.template().unwrap();
    let req = import::required_kinds(&ls);
    assert!(req.iter().any(|k| k == "date"));
    let req_refs: Vec<&str> = req.iter().map(String::as_str).collect();
    let albums = s3
        .lib
        .albums_and_tracks(
            Collection::Inbox,
            &[],
            &[],
            &ls.rules.splitter(),
            &req_refs,
            None,
            Some(&tmpl),
        )
        .unwrap();
    let att = albums[0]
        .0
        .attention
        .as_ref()
        .expect("unparseable date needs attention");
    assert_eq!(att.tracks, 1, "{att:?}");
    assert!(att.missing.contains(&"date".to_string()), "{att:?}");
}

// Bugs caught: 2, False positives: 0
#[test]
fn custom_tags_end_to_end_scan_coverage_import_and_appearance() {
    use coversync_core::rules::{CustomTag, CustomTagScope};

    let s = setup(
        "custom-tags-e2e",
        "{album_artist}/{album}/<{track_number} - >{title}",
    );
    let dir = s.root.parent().unwrap().to_path_buf();
    let inbox_dir = dir.join("Inbox/Record");
    // Write a raw Vorbis comment `SERIES=Macross` BEFORE `series` is registered as a custom tag.
    for n in [1, 2] {
        let p = inbox_dir.join(format!("{n}.flac"));
        tags::write_with_kinds_and_custom(
            &p,
            &TagEdit::default(),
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
    let cov_before = s.lib.tag_coverage(None).unwrap();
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

    // Rescan without modifying file mtimes: custom_tag_reader mismatch forces a re-read.
    rescan(&s);
    let cov_after = s.lib.tag_coverage(None).unwrap();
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
    let covers = CoverCache::new(dir.join("cache")).unwrap();
    let progress = Progress::default();
    let done = import::execute(&s.lib, &covers, &s.album, &Edits::new(), None, &progress).unwrap();
    assert_eq!(done.files, 2);
    assert!(s.root.join("Macross/Record/01 - One.flac").exists());
    assert!(s.root.join("Macross/Record/02 - Two.flac").exists());

    // Device paths with custom tags: rendered via PathCache, and fall back to
    // Library paths if the custom tag is later removed from the Library.
    let cache = coversync_core::sync::PathCache::default();
    let dev_sync = coversync_core::sync::DeviceSync {
        version: 1,
        settings: coversync_core::sync::DeviceSettings {
            structure: Some("Custom/{series}/{title}".into()),
            ..Default::default()
        },
    };
    let dev_paths = cache.paths(&s.lib, 1, &dev_sync).unwrap().unwrap();
    assert_eq!(
        dev_paths
            .files
            .iter()
            .map(|f| f.path.as_str())
            .collect::<Vec<_>>(),
        ["Custom/Macross/One.flac", "Custom/Macross/Two.flac"]
    );

    // Appearance accepts `series` in sort/filter lists, migrates legacy
    // `attention`/`collection` sort tabs through `Library::appearance()`, and
    // prunes removed custom tags cleanly.
    let legacy = coversync_core::appearance::AppearanceSetup {
        sort_tabs: vec![
            "attention".into(),
            "collection".into(),
            "series".into(),
            "album_artist".into(),
        ],
        filter_tags: vec!["genre".into(), "series".into()],
        cover_size: 176,
    };
    {
        let conn = rusqlite::Connection::open(dir.join("state").join(coversync_core::db::LOCAL_DB))
            .unwrap();
        let json = serde_json::to_string(&legacy).unwrap();
        conn.execute(
            "INSERT INTO settings (key, value) VALUES ('appearance', ?1)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            [json],
        )
        .unwrap();
    }
    let loaded = s.lib.appearance().unwrap();
    assert!(loaded.sort_tabs.contains(&"series".to_string()));
    assert!(loaded.filter_tags.contains(&"attention".to_string()));
    assert!(loaded.filter_tags.contains(&"collection".to_string()));
    assert!(loaded.filter_tags.contains(&"series".to_string()));

    // Removing `series` from custom tags prunes Appearance, drops it on rescan,
    // and lets PathCache fall back to the Library's paths rather than erroring.
    let mut stripped = ls;
    stripped.rules.custom_tags.retain(|t| t.id != "series");
    stripped.rules.required_tags.clear();
    stripped.structure = "{album}/<{track_number} - >{title}".into();
    s.lib
        .set_library_setup(stripped.normalize().unwrap())
        .unwrap();
    rescan(&s);
    let cov_stripped = s.lib.tag_coverage(None).unwrap();
    assert!(!cov_stripped.kinds.iter().any(|k| k.id == "series"));
    let pruned = s.lib.appearance().unwrap();
    assert!(!pruned.sort_tabs.contains(&"series".to_string()));
    assert!(!pruned.filter_tags.contains(&"series".to_string()));
    assert!(pruned.filter_tags.contains(&"attention".to_string()));
    let fallback = cache.paths(&s.lib, 1, &dev_sync).unwrap().unwrap();
    assert_eq!(
        fallback
            .files
            .iter()
            .map(|f| f.path.as_str())
            .collect::<Vec<_>>(),
        [
            "Macross/Record/01 - One.flac",
            "Macross/Record/02 - Two.flac"
        ]
    );
}

// Bugs caught: 0, False positives: 0
#[test]
fn import_plan_refuses_structure_that_splits_album_across_folders() {
    let s = setup("split-guard", "{artist}/{album}/{title}");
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
    let discs = setup("disc-guard", "{album}/Disc {disc_number}/{title}");
    let ok = discs.plan([&[("disc_number", "1")], &[("disc_number", "2")]]);
    assert!(ok.ready(), "{ok:?}");
}
