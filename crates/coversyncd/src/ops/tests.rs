use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use coversync_core::Collection;
use coversync_core::identify::{Stage, Step};
use coversync_core::rules::{CustomTag, CustomTagScope};

use super::albums::{
    ListAlbumsParams, NONE_VALUE, SortOrder, get_album_view, list_albums, list_tag_values,
    status_counts,
};
use super::identify::{identify_and_wait, rescan_and_wait};
use super::import::{ImportParams, execute_import_unified};
use super::setup::{
    HideTracksPatch, InboxSetupPatch, LibrarySetupPatch, patch_inbox_setup, patch_library_setup,
};
use super::tags::{dry_run_album_tags, update_album_tags};
use crate::Shared;
use crate::events::Notice;
use crate::samples::{flac, mp3};
use crate::scan_now;
use crate::suggest::{IdentifyRequest, Snapshot};

fn setup_state(dir: &Path) -> Shared {
    let inbox = dir.join("inbox");
    let library = dir.join("library");
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::create_dir_all(&library).unwrap();
    let state = crate::test_state(dir);
    let mut inbox_setup = state.lib.inbox_setup().unwrap();
    inbox_setup.folder = Some(inbox.display().to_string());
    state.lib.set_inbox_setup(inbox_setup).unwrap();
    let mut lib_setup = state.lib.library_setup().unwrap();
    lib_setup.folder = Some(library.display().to_string());
    state.lib.set_library_setup(lib_setup).unwrap();
    state
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn list_albums_filters_sorts_searches_and_paginates() {
    let tmp = tempfile::tempdir().unwrap();
    let state = setup_state(tmp.path());
    let inbox = tmp.path().join("inbox");

    // Require genre so album 2 flags needs_attention.
    let mut lib_setup = state.lib.library_setup().unwrap();
    lib_setup.rules.required_tags = vec!["genre".into()];
    lib_setup.rules.custom_tags = vec![CustomTag {
        id: "series".into(),
        label: "Series".into(),
        scope: CustomTagScope::Album,
    }];
    state.lib.set_library_setup(lib_setup).unwrap();

    flac(
        &inbox.join("AlbumA/01.flac"),
        &[
            "ALBUM=Starlight",
            "ALBUMARTIST=Alpha",
            "ARTIST=Alpha",
            "TITLE=Opening Theme",
            "TRACKNUMBER=1",
            "DATE=2022",
            "GENRE=Rock;Pop",
            "COLLECTION=Anime",
            "SERIES=Luna",
        ],
    );
    // AlbumB has a track gap (1 and 3 -> incomplete) and missing genre (needs_attention).
    flac(
        &inbox.join("AlbumB/01.flac"),
        &[
            "ALBUM=Moonbeam",
            "ALBUMARTIST=Beta",
            "ARTIST=Beta",
            "TITLE=First Light",
            "TRACKNUMBER=1",
            "DATE=2020",
        ],
    );
    flac(
        &inbox.join("AlbumB/03.flac"),
        &[
            "ALBUM=Moonbeam",
            "ALBUMARTIST=Beta",
            "ARTIST=Beta",
            "TITLE=Finale 桜",
            "TRACKNUMBER=3",
            "DATE=2020",
        ],
    );
    flac(
        &inbox.join("AlbumC/01.flac"),
        &[
            "ALBUM=Daybreak",
            "ALBUMARTIST=Gämma",
            "ARTIST=Gämma",
            "TITLE=Sunrise",
            "TRACKNUMBER=1",
            "DATE=2024",
            "GENRE=Jazz",
        ],
    );
    // Give each album a distinct modification time so `sort: "recent"` ordering is unambiguous.
    let base_time = std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    for (rel, offset) in [
        ("AlbumA/01.flac", 100),
        ("AlbumB/01.flac", 300),
        ("AlbumB/03.flac", 300),
        ("AlbumC/01.flac", 200),
    ] {
        std::fs::OpenOptions::new()
            .write(true)
            .open(inbox.join(rel))
            .unwrap()
            .set_modified(base_time + Duration::from_secs(offset))
            .unwrap();
    }
    scan_now(&state);

    let counts = status_counts(&state).await.unwrap();
    assert_eq!(counts.inbox_albums, 3);
    assert_eq!(counts.inbox_needs_attention, 1);

    // Search by track title including Unicode.
    let res = list_albums(
        &state,
        ListAlbumsParams {
            collection: Collection::Inbox,
            query: Some("桜".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(res.total, 1);
    assert_eq!(res.albums[0].title, "Moonbeam");

    // Each word can be anywhere on the album, on another track too, but none can be missing.
    for (query, found) in [
        ("beta moonbeam", &["Moonbeam"][..]),
        ("桜 light", &["Moonbeam"]),
        ("beta starlight", &[]),
        (" ", &["Starlight", "Moonbeam", "Daybreak"]),
    ] {
        let params = ListAlbumsParams {
            collection: Collection::Inbox,
            query: Some(query.into()),
            ..Default::default()
        };
        let res = list_albums(&state, params).await.unwrap();
        let titles: Vec<&str> = res.albums.iter().map(|a| a.title.as_str()).collect();
        assert_eq!(titles, found, "query '{query}'");
    }

    // Search must not match tag key names ("title") or the Inbox root folder name ("inbox").
    for noise in ["title", "inbox", "album_artist"] {
        let res = list_albums(
            &state,
            ListAlbumsParams {
                collection: Collection::Inbox,
                query: Some(noise.into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(
            res.total, 0,
            "query '{noise}' should not match metadata keys or root path"
        );
    }

    // Filter by custom tag not in Appearance sidebar defaults.
    let res = list_albums(
        &state,
        ListAlbumsParams {
            collection: Collection::Inbox,
            filters: HashMap::from([("series".into(), vec!["luna".into()])]),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(res.total, 1);
    assert_eq!(res.albums[0].title, "Starlight");
    assert_eq!(res.albums[0].collection_tag.as_deref(), Some("Anime"));

    // Filters ignore case, beyond ASCII too.
    let res = list_albums(
        &state,
        ListAlbumsParams {
            collection: Collection::Inbox,
            filters: HashMap::from([("album_artist".into(), vec!["GÄMMA".into()])]),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(res.total, 1);
    assert_eq!(res.albums[0].title, "Daybreak");

    // Filter by __none__ on collection.
    let res = list_albums(
        &state,
        ListAlbumsParams {
            collection: Collection::Inbox,
            filters: HashMap::from([("collection".into(), vec![NONE_VALUE.into()])]),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(res.total, 2);

    // Only the incomplete ones.
    let res = list_albums(
        &state,
        ListAlbumsParams {
            collection: Collection::Inbox,
            filters: HashMap::from([("needs_attention".into(), vec!["Incomplete".into()])]),
            needs_attention: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(res.total, 1);
    assert_eq!(res.albums[0].title, "Moonbeam");

    // Sort by year descending + paginate.
    let page1 = list_albums(
        &state,
        ListAlbumsParams {
            collection: Collection::Inbox,
            sort: Some("year".into()),
            order: Some(SortOrder::Desc),
            limit: Some(2),
            offset: 0,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(page1.total, 3);
    assert_eq!(page1.albums.len(), 2);
    assert_eq!(page1.albums[0].year, Some(2024));
    assert_eq!(page1.albums[1].year, Some(2022));

    let page2 = list_albums(
        &state,
        ListAlbumsParams {
            collection: Collection::Inbox,
            sort: Some("year".into()),
            order: Some(SortOrder::Desc),
            limit: Some(2),
            offset: 2,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(page2.albums.len(), 1);
    assert_eq!(page2.albums[0].year, Some(2020));

    // Sorting by "recent" without explicit order returns newest added_at first
    // (AlbumB=300, AlbumC=200, AlbumA=100).
    let recent = list_albums(
        &state,
        ListAlbumsParams {
            collection: Collection::Inbox,
            sort: Some("recent".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let recent_titles: Vec<&str> = recent.albums.iter().map(|a| a.title.as_str()).collect();
    assert_eq!(recent_titles, vec!["Moonbeam", "Daybreak", "Starlight"]);
}

/// A structure an earlier version accepted may stop parsing: albums are then
/// judged by the rules alone.
// Bugs caught: 0, False positives: 1
#[tokio::test]
async fn albums_are_listed_while_the_stored_structure_cant_be_parsed() {
    let tmp = tempfile::tempdir().unwrap();
    let state = setup_state(tmp.path());
    let mut lib_setup = state.lib.library_setup().unwrap();
    lib_setup.rules.required_tags = vec!["genre".into()];
    state.lib.set_library_setup(lib_setup).unwrap();
    rusqlite::Connection::open(
        tmp.path()
            .join("library")
            .join(coversync_core::db::LIBRARY_DB),
    )
    .unwrap()
    .execute(
        "UPDATE settings SET value = json_set(value, '$.structure', '{album')
             WHERE key = 'library_setup'",
        [],
    )
    .unwrap();
    assert!(state.lib.library_setup().unwrap().template().is_err());

    // No genre, and none of the album artist the default structure needs.
    flac(
        &tmp.path().join("inbox/A/01.flac"),
        &["ALBUM=Starlight", "TITLE=Opening"],
    );
    scan_now(&state);
    let params = ListAlbumsParams {
        collection: Collection::Inbox,
        ..Default::default()
    };
    let res = list_albums(&state, params).await.unwrap();
    assert_eq!(res.total, 1);
    assert_eq!(res.albums[0].attention.as_ref().unwrap().missing, ["genre"]);
}

/// As in the web UI and the Android app: albums without a value come last in
/// either order, and equal ones stay by artist.
// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn sorting_albums_puts_those_without_a_value_last() {
    let tmp = tempfile::tempdir().unwrap();
    let state = setup_state(tmp.path());
    for (artist, tags) in [
        ("Alpha", &[][..]),
        ("Beta", &["DATE=2020", "GENRE=Rock", "LABEL=Moon"]),
        ("Delta", &["DATE=2024", "GENRE=Jazz", "LABEL=Sun"]),
        ("Gamma", &["DATE=2024", "GENRE=Jazz", "LABEL=Sun"]),
    ] {
        let names = [
            format!("ALBUM={artist} Songs"),
            format!("ALBUMARTIST={artist}"),
        ];
        let mut comments: Vec<&str> = names.iter().map(String::as_str).collect();
        comments.extend(tags);
        flac(
            &tmp.path().join(format!("inbox/{artist}/01.flac")),
            &comments,
        );
    }
    scan_now(&state);
    let sorted = async |sort: &str, order| {
        let params = ListAlbumsParams {
            collection: Collection::Inbox,
            sort: Some(sort.into()),
            order: Some(order),
            ..Default::default()
        };
        let found = list_albums(&state, params).await.unwrap().albums;
        let artists: Vec<String> = found.into_iter().map(|a| a.artist).collect();
        artists.join(" ")
    };
    for (sort, rising, falling) in [
        ("year", "Beta Delta Gamma Alpha", "Delta Gamma Beta Alpha"),
        ("genre", "Delta Gamma Beta Alpha", "Beta Delta Gamma Alpha"),
        ("label", "Beta Delta Gamma Alpha", "Delta Gamma Beta Alpha"),
    ] {
        assert_eq!(sorted(sort, SortOrder::Asc).await, rising, "{sort}");
        assert_eq!(sorted(sort, SortOrder::Desc).await, falling, "{sort}");
    }
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn list_tag_values_counts_facets_and_none() {
    let tmp = tempfile::tempdir().unwrap();
    let state = setup_state(tmp.path());
    let inbox = tmp.path().join("inbox");

    flac(
        &inbox.join("A/01.flac"),
        &["ALBUM=A", "ARTIST=X", "TITLE=T", "GENRE=Rock;Pop"],
    );
    flac(
        &inbox.join("B/01.flac"),
        &["ALBUM=B", "ARTIST=Y", "TITLE=T", "GENRE=Rock"],
    );
    flac(
        &inbox.join("C/01.flac"),
        &["ALBUM=C", "ARTIST=Z", "TITLE=T"],
    );
    scan_now(&state);

    let facets = list_tag_values(&state, Collection::Inbox, "genre".into(), None, None)
        .await
        .unwrap();
    assert_eq!(facets.none_count, 1);
    assert_eq!(facets.total_distinct, 2);
    assert_eq!(facets.values[0].value, "Rock");
    assert_eq!(facets.values[0].album_count, 2);
    assert_eq!(facets.values[1].value, "Pop");
    assert_eq!(facets.values[1].album_count, 1);

    // Unknown tag kind returns an error.
    assert!(
        list_tag_values(
            &state,
            Collection::Inbox,
            "not_a_real_tag".into(),
            None,
            None
        )
        .await
        .is_err()
    );
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn get_album_view_compacts_shared_and_mixed_tags() {
    let tmp = tempfile::tempdir().unwrap();
    let state = setup_state(tmp.path());
    let inbox = tmp.path().join("inbox");

    flac(
        &inbox.join("Mixed/01.flac"),
        &[
            "ALBUM=Compilation",
            "ALBUMARTIST=Various",
            "ARTIST=Artist One",
            "TITLE=Song 1",
            "TRACKNUMBER=1",
            "GENRE=Electronic",
            "CUSTOM_RO=keep",
        ],
    );
    flac(
        &inbox.join("Mixed/02.flac"),
        &[
            "ALBUM=Compilation",
            "ALBUMARTIST=Various",
            "ARTIST=Artist Two",
            "TITLE=Song 2",
            "TRACKNUMBER=2",
            "GENRE=Electronic",
        ],
    );
    scan_now(&state);

    let list = list_albums(
        &state,
        ListAlbumsParams {
            collection: Collection::Inbox,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let album_id = list.albums[0].id.clone();

    let view = get_album_view(&state, album_id, true, true).await.unwrap();
    let tags = view.tags.expect("tags included");
    assert_eq!(
        tags.shared_tags.get("album").map(String::as_str),
        Some("Compilation")
    );
    assert_eq!(
        tags.shared_tags.get("genre").map(String::as_str),
        Some("Electronic")
    );
    assert!(tags.mixed_tags.contains(&"artist".to_string()));
    assert!(!tags.shared_tags.contains_key("title"));
    assert_eq!(tags.tracks.len(), 2);
    assert_eq!(
        tags.tracks[0].tags.get("artist").map(String::as_str),
        Some("Artist One")
    );
    assert_eq!(
        tags.tracks[1].tags.get("artist").map(String::as_str),
        Some("Artist Two")
    );
    let ro = tags.tracks[0].readonly_tags.as_ref().unwrap();
    assert!(ro.iter().any(|(k, v)| k == "CUSTOM_RO" && v == "keep"));
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn patch_library_and_inbox_setup_preserves_untouched_fields() {
    let tmp = tempfile::tempdir().unwrap();
    let state = setup_state(tmp.path());
    state.lib.set_acoustid_key(Some("secret-key-1234")).unwrap();

    // Add collections incrementally while preserving folder & separator.
    let (resp, rescan) = patch_library_setup(
        &state,
        LibrarySetupPatch {
            add_collections: Some(vec!["Anime".into(), "Games".into()]),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(!rescan);
    assert_eq!(resp.setup.rules.collections, vec!["Anime", "Games"]);
    assert!(resp.setup.folder.is_some());

    // Remove one collection, add a custom tag (triggers rescan).
    let (resp, rescan) = patch_library_setup(
        &state,
        LibrarySetupPatch {
            remove_collections: Some(vec!["games".into()]),
            add_custom_tags: Some(vec![CustomTag {
                id: String::new(),
                label: "Franchise".into(),
                scope: CustomTagScope::Album,
            }]),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(rescan);
    assert_eq!(resp.setup.rules.collections, vec!["Anime"]);
    assert_eq!(resp.setup.rules.custom_tags.len(), 1);
    assert_eq!(resp.setup.rules.custom_tags[0].id, "franchise");

    // Reject conflicting full + incremental collection arguments.
    assert!(
        patch_library_setup(
            &state,
            LibrarySetupPatch {
                collections: Some(vec!["A".into()]),
                add_collections: Some(vec!["B".into()]),
                ..Default::default()
            },
        )
        .await
        .is_err()
    );

    // Patch Inbox setup without disturbing folder or AcoustID key.
    let (inbox_resp, moved) = patch_inbox_setup(
        &state,
        InboxSetupPatch {
            keep_added: Some(true),
            trash_days: Some(14),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(!moved);
    assert!(inbox_resp.setup.keep_added);
    assert_eq!(inbox_resp.setup.trash_days, 14);
    assert!(inbox_resp.setup.folder.is_some());
    assert_eq!(inbox_resp.suggest.key_hint.as_deref(), Some("1234"));
    assert_eq!(
        state.lib.acoustid_key().unwrap().as_deref(),
        Some("secret-key-1234")
    );
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn rescan_and_wait_waits_for_new_scan_after_held_jobs_lock() {
    let tmp = tempfile::tempdir().unwrap();
    let state = setup_state(tmp.path());
    let inbox = tmp.path().join("inbox");
    scan_now(&state);

    // Hold the jobs lock to simulate a scan already in progress that publishes
    // ScanFinished before releasing the lock.
    let guard = state.jobs.lock().await;
    let waiter = {
        let s = state.clone();
        tokio::spawn(
            async move { rescan_and_wait(&s, Duration::from_secs(10), |_| async {}).await },
        )
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    // Publish an earlier scan's ScanFinished while still holding the lock,
    // then add a new file and release the lock so the queued scan picks it up.
    state
        .events
        .publish(Notice::ScanFinished(coversync_core::ScanProgress::default()));
    flac(
        &inbox.join("NewArrival/01.flac"),
        &["ALBUM=New", "ARTIST=A", "TITLE=T"],
    );
    drop(guard);

    let progress = waiter.await.unwrap().unwrap();
    assert!(!progress.running);
    assert_eq!(progress.albums, 1);
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn identify_and_wait_errors_when_job_is_forgotten() {
    let tmp = tempfile::tempdir().unwrap();
    let state = setup_state(tmp.path());
    let album_id = "album-replaced".to_string();
    let step = Step {
        stage: Stage::Reading,
        done: 0,
        total: 1,
    };
    state.identify.stand_in(&album_id, Snapshot::Running(step));

    let err = identify_and_wait(
        &state,
        IdentifyRequest {
            album_id: album_id.clone(),
            release_id: None,
            romanize: None,
            refresh: false,
            fresh: false,
        },
        Duration::from_secs(5),
        |_, _, _| async { state.identify.forget(&album_id) },
    )
    .await
    .expect_err("must fail when forgotten");
    assert_eq!(err.0, axum::http::StatusCode::CONFLICT);
}

// Importing a single copies off-vocal tracks into the Library, hides them when
// hide_tracks is enabled, and keeps album-wide tag edits applied to hidden
// files.
// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn hide_tracks_imports_copies_hides_and_edits() {
    let tmp = tempfile::tempdir().unwrap();
    let state = setup_state(tmp.path());
    let inbox = tmp.path().join("inbox");

    flac(
        &inbox.join("Single/01.flac"),
        &[
            "ALBUM=Starlight",
            "ALBUMARTIST=Singer",
            "ARTIST=Singer",
            "TITLE=Starlight",
            "TRACKNUMBER=1",
            "TRACKTOTAL=2",
            "DATE=2025",
            "GENRE=Anime",
        ],
    );
    flac(
        &inbox.join("Single/02.flac"),
        &[
            "ALBUM=Starlight",
            "ALBUMARTIST=Singer",
            "ARTIST=Singer",
            "TITLE=Starlight (off vocal)",
            "TRACKNUMBER=2",
            "TRACKTOTAL=2",
            "DATE=2025",
            "GENRE=Anime",
        ],
    );
    scan_now(&state);

    let (resp, rescan) = patch_library_setup(
        &state,
        LibrarySetupPatch {
            hide_tracks: Some(HideTracksPatch {
                enabled: Some(true),
                patterns: None,
            }),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(!rescan);
    assert!(resp.setup.rules.hide_tracks.enabled);

    // Inbox still shows both tracks before import.
    let inbox_list = list_albums(
        &state,
        ListAlbumsParams {
            collection: Collection::Inbox,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(inbox_list.albums.len(), 1);
    assert_eq!(inbox_list.albums[0].track_count, 2);
    assert_eq!(inbox_list.albums[0].hidden_tracks, 0);

    // Import copies both tracks into the Library.
    let imported = execute_import_unified(
        &state,
        ImportParams {
            album_id: inbox_list.albums[0].id.clone(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(imported.files, 2);

    // Library list reports 1 visible track, 1 hidden track, and complete.
    let lib_list = list_albums(
        &state,
        ListAlbumsParams {
            collection: Collection::Library,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(lib_list.albums.len(), 1);
    assert_eq!(lib_list.albums[0].track_count, 1);
    assert_eq!(lib_list.albums[0].hidden_tracks, 1);
    assert!(lib_list.albums[0].incomplete.is_none());

    // Album view includes both tracks with the off-vocal marked hidden.
    let view = get_album_view(&state, imported.album_id.clone(), true, false)
        .await
        .unwrap();
    assert_eq!(view.detail.tracks.len(), 2);
    assert!(!view.detail.tracks[0].hidden);
    assert!(view.detail.tracks[1].hidden);

    // Album-wide tag edit writes to both visible and hidden files.
    let write = update_album_tags(
        &state,
        imported.album_id.clone(),
        view.detail.version.clone(),
        HashMap::from([("genre".into(), "J-Pop".into())]),
        HashMap::new(),
    )
    .await
    .unwrap();
    assert_eq!(write.files_written, 2);
    let updated = get_album_view(&state, write.album_id.clone(), true, false)
        .await
        .unwrap();
    assert_eq!(
        updated
            .tags
            .unwrap()
            .shared_tags
            .get("genre")
            .map(String::as_str),
        Some("J-Pop")
    );
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn a_dry_run_plans_the_moves_the_save_makes() {
    let tmp = tempfile::tempdir().unwrap();
    let state = setup_state(tmp.path());
    let mut setup = state.lib.library_setup().unwrap();
    setup.structure = "{genre}/{album}/{disc_number}-{track_number} - {title}".into();
    state.lib.set_library_setup(setup).unwrap();
    let (one, two) = (
        tmp.path().join("inbox/A/1.flac"),
        tmp.path().join("inbox/A/2.mp3"),
    );
    flac(&one, &[]);
    mp3(&two);
    for (file, number) in [(one, "1"), (two, "2")] {
        let kinds = [
            ("title", "Song"),
            ("artist", "Solo"),
            ("album_artist", "Solo"),
            ("album", "Drift"),
            ("genre", "Pop"),
            ("disc_number", "1"),
            ("track_number", number),
        ];
        let kinds = kinds.map(|(kind, value)| (kind, value.to_string()));
        coversync_core::tags::write(&file, &kinds, &[]).unwrap();
    }
    scan_now(&state);
    let all = ListAlbumsParams {
        collection: Collection::Inbox,
        ..Default::default()
    };
    let import = ImportParams {
        album_id: list_albums(&state, all).await.unwrap().albums[0].id.clone(),
        ..Default::default()
    };
    let mut id = execute_import_unified(&state, import)
        .await
        .unwrap()
        .album_id;
    let ids: Vec<i64> = {
        let album = state.lib.album(&id).unwrap().unwrap();
        album.tracks.iter().map(|t| t.id).collect()
    };
    let root = state.lib.library_folder().unwrap().unwrap();
    let places = || {
        let place = |id: &i64| state.lib.track_file(*id).unwrap();
        ids.iter().map(place).collect::<Vec<_>>()
    };

    let kinds = |pairs: &[(&str, &str)]| {
        let pairs = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string()));
        pairs.collect::<HashMap<_, _>>()
    };
    for (album_tags, second) in [
        (&[("disc_number", "02")][..], &[("track_number", "007")][..]),
        (&[("disc_number", "3/4")], &[("track_number", "8/9")]),
        (&[("album", " Renamed ")], &[("title", "Intro")]),
        // An MP3's genre by its number, which reads as its name.
        (&[], &[("genre", "17")]),
    ] {
        let version = state.lib.album(&id).unwrap().unwrap().version;
        let edit = (kinds(album_tags), HashMap::from([(ids[1], kinds(second))]));
        let (album, tracks) = edit.clone();
        let plan = dry_run_album_tags(&state, id.clone(), version.clone(), album, tracks)
            .await
            .unwrap();
        let planned = |file: &std::path::PathBuf| {
            let mut moves = plan.planned_moves.iter();
            let here = moves.find(|m| root.join(&m.from) == *file);
            here.map_or(file.clone(), |m| root.join(&m.to))
        };
        let expected: Vec<_> = places().iter().map(planned).collect();
        let saved = update_album_tags(&state, id, version, edit.0, edit.1)
            .await
            .unwrap();
        assert_eq!(places(), expected);
        assert_eq!(saved.files_moved, plan.planned_moves.len());
        id = saved.album_id;
    }
}
