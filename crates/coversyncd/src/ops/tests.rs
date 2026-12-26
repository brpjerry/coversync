use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use coversync_core::Collection;
use coversync_core::rules::{CustomTag, CustomTagScope};

use super::albums::{
    ListAlbumsParams, NONE_VALUE, SortOrder, get_album_view, list_albums, list_tag_values,
    status_counts,
};
use super::identify::{identify_and_wait, rescan_and_wait};
use super::import::{execute_import_unified, plan_import_unified, undo_import};
use super::maintenance::{apply_restructure, delete_albums, preview_restructure};
use super::setup::{
    HideTracksPatch, InboxSetupPatch, LibrarySetupPatch, patch_inbox_setup, patch_library_setup,
};
use super::tags::{BatchItemStatus, batch_update_albums, dry_run_album_tags, update_album_tags};
use crate::Shared;
use crate::api::TagWriteError;
use crate::events::Notice;
use crate::suggest::{IdentifyRequest, Snapshot};

static SEQ: AtomicU64 = AtomicU64::new(0);

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("coversyncd-ops-{name}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Minimal valid FLAC file with Vorbis comments and a short frame sync header.
fn flac(path: &Path, comments: &[&str]) {
    let mut b = b"fLaC".to_vec();
    b.extend([0, 0, 0, 34, 0x10, 0x00, 0x10, 0x00, 0, 0, 0, 0, 0, 0]);
    let packed: u64 = (44100 << 44) | (1 << 41) | (15 << 36);
    b.extend(packed.to_be_bytes());
    b.extend([0u8; 16]);
    let mut block = Vec::new();
    block.extend(9u32.to_le_bytes());
    block.extend(b"coversync");
    block.extend((comments.len() as u32).to_le_bytes());
    for c in comments {
        block.extend((c.len() as u32).to_le_bytes());
        block.extend(c.as_bytes());
    }
    b.push(0x80 | 4);
    b.extend(&(block.len() as u32).to_be_bytes()[1..]);
    b.extend(block);
    b.extend([0xFF, 0xF8, 0x69, 0x08, 0x00, 0x00, 0x00, 0x00]);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, b).unwrap();
}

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

fn scan_now(state: &Shared) {
    coversync_core::scan::scan(&state.lib, &state.covers, &state.roots(), &state.progress).unwrap();
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn list_albums_filters_sorts_searches_and_paginates() {
    let tmp = Scratch::new("list-albums");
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
            "ALBUMARTIST=Gamma",
            "ARTIST=Gamma",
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

    // Incomplete-only and needs_attention.
    let res = list_albums(
        &state,
        ListAlbumsParams {
            collection: Collection::Inbox,
            incomplete_only: true,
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

/// As in the web UI and the Android app: albums without a value come last in
/// either order, and equal ones stay by artist.
// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn sorting_albums_puts_those_without_a_value_last() {
    let tmp = Scratch::new("sort-albums");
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
    let tmp = Scratch::new("tag-values");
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
    let tmp = Scratch::new("compact-tags");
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
async fn dry_run_write_conflict_and_batch_update_tags() {
    let tmp = Scratch::new("tags-ops");
    let state = setup_state(tmp.path());
    let inbox = tmp.path().join("inbox");

    flac(
        &inbox.join("A/01.flac"),
        &[
            "ALBUM=Old Title",
            "ALBUMARTIST=Singer",
            "ARTIST=Singer",
            "TITLE=Track One",
            "TRACKNUMBER=1",
            "GENRE=Pop",
        ],
    );
    flac(
        &inbox.join("B/01.flac"),
        &[
            "ALBUM=Second Album",
            "ALBUMARTIST=Singer",
            "ARTIST=Singer",
            "TITLE=Track Two",
            "TRACKNUMBER=1",
            "GENRE=Rock",
        ],
    );
    scan_now(&state);

    let inbox_albums = list_albums(
        &state,
        ListAlbumsParams {
            collection: Collection::Inbox,
            sort: Some("title".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let imp_a = execute_import_unified(
        &state,
        inbox_albums.albums[0].id.clone(),
        HashMap::new(),
        HashMap::new(),
        None,
        None,
        None,
    )
    .await
    .unwrap();
    let imp_b = execute_import_unified(
        &state,
        inbox_albums.albums[1].id.clone(),
        HashMap::new(),
        HashMap::new(),
        None,
        None,
        None,
    )
    .await
    .unwrap();

    let detail_a = state.lib.album(&imp_a.album_id).unwrap().unwrap();
    let orig_path = state
        .lib
        .track_path(detail_a.tracks[0].id)
        .unwrap()
        .unwrap();

    // Dry-run renaming the album previews relocation without touching disk.
    let dry = dry_run_album_tags(
        &state,
        detail_a.album.id.clone(),
        detail_a.version.clone(),
        None,
        HashMap::from([("album".into(), "New Title".into())]),
        HashMap::new(),
    )
    .await
    .unwrap();
    assert_eq!(dry.files_to_write, 1);
    assert_eq!(dry.planned_moves.len(), 1);
    assert!(dry.planned_moves[0].to.contains("New Title"));
    assert!(orig_path.exists(), "dry run must not move files");

    // Subscribe to events, then perform the real write.
    let mut events = state.events.subscribe();
    let saved = update_album_tags(
        &state,
        detail_a.album.id.clone(),
        detail_a.version.clone(),
        None,
        HashMap::from([("album".into(), "New Title".into())]),
        HashMap::new(),
    )
    .await
    .unwrap();
    assert_eq!(saved.files_written, 1);
    assert_eq!(saved.files_moved, 1);
    assert!(!orig_path.exists());
    let mut saw_change = false;
    while let Ok(notice) = events.try_recv() {
        if matches!(notice, Notice::AlbumChanged { .. }) {
            saw_change = true;
        }
    }
    assert!(saw_change, "tag write must publish AlbumChanged notice");

    // Reusing the stale version (even with a removed track id in track_tags)
    // returns a Conflict rather than a 422 "Track isn't in this album".
    let conflict = update_album_tags(
        &state,
        saved.album_id.clone(),
        detail_a.version.clone(),
        None,
        HashMap::from([("genre".into(), "Jazz".into())]),
        HashMap::from([(999_999, HashMap::from([("title".into(), "Gone".into())]))]),
    )
    .await;
    assert!(matches!(conflict, Err(TagWriteError::Conflict(_))));

    // Batch update: dry-run then apply across both albums + one missing ID.
    let batch_dry = batch_update_albums(
        &state,
        vec![
            saved.album_id.clone(),
            imp_b.album_id.clone(),
            "nonexistent".into(),
        ],
        HashMap::from([("genre".into(), "Rock".into())]),
        true,
    )
    .await
    .unwrap();
    assert!(batch_dry.dry_run);
    assert_eq!(batch_dry.updated, 1);
    assert_eq!(batch_dry.unchanged, 1);
    assert_eq!(batch_dry.failed, 1);
    assert!(matches!(
        batch_dry.results[0].status,
        BatchItemStatus::WouldUpdate
    ));
    assert!(matches!(
        batch_dry.results[1].status,
        BatchItemStatus::Unchanged
    ));

    let batch_apply = batch_update_albums(
        &state,
        vec![saved.album_id.clone(), imp_b.album_id.clone()],
        HashMap::from([("genre".into(), "Rock".into())]),
        false,
    )
    .await
    .unwrap();
    assert_eq!(batch_apply.updated, 1);
    assert_eq!(batch_apply.unchanged, 1);
    assert_eq!(batch_apply.failed, 0);
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn plan_import_execute_and_undo_unified() {
    let tmp = Scratch::new("import-undo");
    let state = setup_state(tmp.path());
    let inbox = tmp.path().join("inbox");

    let mut lib_setup = state.lib.library_setup().unwrap();
    lib_setup.rules.required_tags = vec!["genre".into()];
    state.lib.set_library_setup(lib_setup).unwrap();

    flac(
        &inbox.join("NeedsGenre/01.flac"),
        &[
            "ALBUM=Debut",
            "ALBUMARTIST=Band",
            "ARTIST=Band",
            "TITLE=Intro",
            "TRACKNUMBER=1",
        ],
    );
    scan_now(&state);

    let inbox_id = list_albums(
        &state,
        ListAlbumsParams {
            collection: Collection::Inbox,
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .albums[0]
        .id
        .clone();

    // Without edits, plan reports missing genre.
    let plan_missing = plan_import_unified(
        &state,
        inbox_id.clone(),
        HashMap::new(),
        HashMap::new(),
        None,
        None,
        None,
    )
    .await
    .unwrap();
    assert!(!plan_missing.ready());
    assert!(plan_missing.failing.contains(&"genre".to_string()));

    // With album_tags filling genre, plan is ready and import succeeds.
    let edits = HashMap::from([("genre".into(), "Indie".into())]);
    let plan_ok = plan_import_unified(
        &state,
        inbox_id.clone(),
        edits.clone(),
        HashMap::new(),
        None,
        None,
        None,
    )
    .await
    .unwrap();
    assert!(plan_ok.ready());

    let imported = execute_import_unified(
        &state,
        inbox_id.clone(),
        edits,
        HashMap::new(),
        None,
        None,
        None,
    )
    .await
    .unwrap();
    let lib_album = state.lib.album(&imported.album_id).unwrap().unwrap();
    assert!(lib_album.undo_import);

    // Undo rejects stale version, succeeds with current version.
    assert!(
        undo_import(&state, imported.album_id.clone(), "wrong-version".into())
            .await
            .is_err()
    );
    let undone = undo_import(&state, imported.album_id.clone(), lib_album.version)
        .await
        .unwrap();
    assert_eq!(undone.inbox_id, inbox_id);
    assert!(state.lib.album(&imported.album_id).unwrap().is_none());
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn patch_library_and_inbox_setup_preserves_untouched_fields() {
    let tmp = Scratch::new("setup-patch");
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
async fn delete_albums_permanent_guard_and_trash_mode() {
    let tmp = Scratch::new("delete-guard");
    let state = setup_state(tmp.path());
    let inbox = tmp.path().join("inbox");
    let trash_dir = tmp.path().join("trash");
    std::fs::create_dir_all(&trash_dir).unwrap();

    flac(
        &inbox.join("One/01.flac"),
        &["ALBUM=One", "ARTIST=A", "TITLE=T"],
    );
    flac(
        &inbox.join("Two/01.flac"),
        &["ALBUM=Two", "ARTIST=B", "TITLE=T"],
    );
    scan_now(&state);

    let albums = list_albums(
        &state,
        ListAlbumsParams {
            collection: Collection::Inbox,
            sort: Some("title".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .albums;
    let id_one = albums[0].id.clone();
    let id_two = albums[1].id.clone();

    // Without trash configured, confirm_permanent=false refuses and leaves files intact.
    assert!(
        delete_albums(&state, vec![id_one.clone()], false)
            .await
            .is_err()
    );
    assert!(inbox.join("One/01.flac").exists());

    // With confirm_permanent=true, permanently deletes.
    let perm = delete_albums(&state, vec![id_one], true).await.unwrap();
    assert!(!perm.trashed);
    assert_eq!(perm.deleted.len(), 1);
    assert!(!inbox.join("One/01.flac").exists());

    // Configure trash folder: confirm_permanent=false moves album to trash.
    patch_inbox_setup(
        &state,
        InboxSetupPatch {
            trash: Some(trash_dir.display().to_string()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let trashed = delete_albums(&state, vec![id_two], false).await.unwrap();
    assert!(trashed.trashed);
    assert_eq!(trashed.deleted.len(), 1);
    assert!(!inbox.join("Two/01.flac").exists());
    assert!(trash_dir.join("Two/01.flac").exists());
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn restructure_preview_and_apply() {
    let tmp = Scratch::new("restructure");
    let state = setup_state(tmp.path());
    let inbox = tmp.path().join("inbox");

    flac(
        &inbox.join("Album/01.flac"),
        &[
            "ALBUM=Echoes",
            "ALBUMARTIST=Solo",
            "ARTIST=Solo",
            "TITLE=Drift",
            "TRACKNUMBER=1",
            "DATE=2023",
        ],
    );
    scan_now(&state);

    let inbox_id = list_albums(
        &state,
        ListAlbumsParams {
            collection: Collection::Inbox,
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .albums[0]
        .id
        .clone();
    execute_import_unified(
        &state,
        inbox_id,
        HashMap::new(),
        HashMap::new(),
        None,
        None,
        None,
    )
    .await
    .unwrap();

    // Change folder structure so existing Library album is misplaced.
    patch_library_setup(
        &state,
        LibrarySetupPatch {
            structure: Some("{album_artist}/{year} - {album}/{track_number} - {title}".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    let preview = preview_restructure(&state).await.unwrap();
    assert_eq!(preview.misplaced_count, 1);
    assert_eq!(preview.albums[0].title, "Echoes");
    assert!(
        preview.albums[0].sample_moves[0]
            .to
            .contains("2023 - Echoes")
    );

    let applied = apply_restructure(&state).await.unwrap();
    assert_eq!(applied.albums, 1);
    assert_eq!(applied.files, 1);
    assert!(applied.failed.is_empty());

    let after = preview_restructure(&state).await.unwrap();
    assert_eq!(after.misplaced_count, 0);
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn rescan_and_identify_await_completion() {
    let tmp = Scratch::new("await-jobs");
    let state = setup_state(tmp.path());
    let inbox = tmp.path().join("inbox");
    flac(&inbox.join("Untagged/01.flac"), &[]);

    let progress = rescan_and_wait(&state, true, Duration::from_secs(10), |_| async {})
        .await
        .unwrap();
    assert!(!progress.running);
    assert_eq!(progress.albums, 1);

    let album_id = list_albums(
        &state,
        ListAlbumsParams {
            collection: Collection::Inbox,
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .albums[0]
        .id
        .clone();

    let snap = identify_and_wait(
        &state,
        IdentifyRequest {
            album_id,
            release_id: None,
            romanize: None,
            refresh: false,
            fresh: false,
        },
        Duration::from_secs(10),
        |_, _, _| async {},
    )
    .await
    .unwrap();
    assert!(matches!(snap, Snapshot::Done { .. }));
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn dry_run_refuses_move_without_stored_library_db() {
    let tmp = Scratch::new("dry-run-unstored");
    let state = setup_state(tmp.path());
    let library = tmp.path().join("library");
    // Place a track directly in Library before any import (so no .coversync DB exists).
    flac(
        &library.join("Artist/Old/01.flac"),
        &[
            "ALBUM=Old",
            "ALBUMARTIST=Artist",
            "ARTIST=Artist",
            "TITLE=Song",
            "TRACKNUMBER=1",
        ],
    );
    scan_now(&state);
    assert!(!state.lib.library_stored().unwrap());

    let album_id = list_albums(
        &state,
        ListAlbumsParams {
            collection: Collection::Library,
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .albums[0]
        .id
        .clone();
    let detail = state.lib.album(&album_id).unwrap().unwrap();
    let rename = HashMap::from([("album".into(), "Renamed".into())]);

    let dry = dry_run_album_tags(
        &state,
        album_id.clone(),
        detail.version.clone(),
        None,
        rename.clone(),
        HashMap::new(),
    )
    .await;
    let real = update_album_tags(
        &state,
        album_id,
        detail.version,
        None,
        rename,
        HashMap::new(),
    )
    .await;
    assert!(matches!(dry, Err(TagWriteError::Api(_))));
    assert!(matches!(real, Err(TagWriteError::Api(_))));
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn rescan_and_wait_waits_for_new_scan_after_held_jobs_lock() {
    let tmp = Scratch::new("rescan-busy");
    let state = setup_state(tmp.path());
    let inbox = tmp.path().join("inbox");
    scan_now(&state);

    // Hold the jobs lock to simulate a scan already in progress that publishes
    // ScanFinished before releasing the lock.
    let guard = state.jobs.lock().await;
    let waiter = {
        let s = state.clone();
        tokio::spawn(async move {
            rescan_and_wait(&s, true, Duration::from_secs(10), |_| async {}).await
        })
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
async fn list_albums_filter_matches_unicode_case_insensitively() {
    let tmp = Scratch::new("unicode-filter");
    let state = setup_state(tmp.path());
    let inbox = tmp.path().join("inbox");
    flac(
        &inbox.join("Bjork/01.flac"),
        &[
            "ALBUM=Homogenic",
            "ALBUMARTIST=Björk",
            "ARTIST=Björk",
            "TITLE=Hunter",
        ],
    );
    scan_now(&state);

    let res = list_albums(
        &state,
        ListAlbumsParams {
            collection: Collection::Inbox,
            filters: HashMap::from([("album_artist".into(), vec!["BJÖRK".into()])]),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(res.total, 1);
    assert_eq!(res.albums[0].title, "Homogenic");
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn identify_and_wait_errors_when_job_is_forgotten() {
    let tmp = Scratch::new("identify-forgotten");
    let state = setup_state(tmp.path());
    let album_id = "album-replaced".to_string();
    state.identify.running(&album_id);

    let s = state.clone();
    let id_c = album_id.clone();
    let waiter = tokio::spawn(async move {
        identify_and_wait(
            &s,
            IdentifyRequest {
                album_id: id_c,
                release_id: None,
                romanize: None,
                refresh: false,
                fresh: false,
            },
            Duration::from_secs(5),
            |_, _, _| async {},
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(30)).await;
    state.identify.forget(&album_id);

    let err = waiter
        .await
        .unwrap()
        .err()
        .expect("must fail when forgotten");
    assert_eq!(err.0, axum::http::StatusCode::CONFLICT);
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn batch_update_albums_finishes_when_caller_aborts() {
    let tmp = Scratch::new("batch-detach");
    let state = setup_state(tmp.path());
    let inbox = tmp.path().join("inbox");
    flac(
        &inbox.join("A/01.flac"),
        &["ALBUM=Alpha", "ARTIST=X", "TITLE=One", "GENRE=Pop"],
    );
    flac(
        &inbox.join("B/01.flac"),
        &["ALBUM=Beta", "ARTIST=Y", "TITLE=Two", "GENRE=Rock"],
    );
    scan_now(&state);

    let inbox_albums = list_albums(
        &state,
        ListAlbumsParams {
            collection: Collection::Inbox,
            sort: Some("title".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let imp_a = execute_import_unified(
        &state,
        inbox_albums.albums[0].id.clone(),
        HashMap::new(),
        HashMap::new(),
        None,
        None,
        None,
    )
    .await
    .unwrap();
    let imp_b = execute_import_unified(
        &state,
        inbox_albums.albums[1].id.clone(),
        HashMap::new(),
        HashMap::new(),
        None,
        None,
        None,
    )
    .await
    .unwrap();

    // Hold the jobs lock while launching batch_update_albums, then abort the
    // caller task before releasing the lock.
    let guard = state.jobs.lock().await;
    let s = state.clone();
    let ids = vec![imp_a.album_id.clone(), imp_b.album_id.clone()];
    let caller = tokio::spawn(async move {
        batch_update_albums(
            &s,
            ids,
            HashMap::from([("genre".into(), "Ambient".into())]),
            false,
        )
        .await
    });
    // Yield so the spawned batch task blocks on `state.jobs` after upfront validation.
    tokio::time::sleep(Duration::from_millis(50)).await;
    caller.abort();
    let _ = caller.await;
    drop(guard);

    for _ in 0..50 {
        let a_genre = state
            .lib
            .album(&imp_a.album_id)
            .unwrap()
            .unwrap()
            .album
            .genre;
        let b_genre = state
            .lib
            .album(&imp_b.album_id)
            .unwrap()
            .unwrap()
            .album
            .genre;
        if a_genre.as_deref() == Some("Ambient") && b_genre.as_deref() == Some("Ambient") {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("detached batch_update_albums did not finish updating both albums");
}

// Importing a single copies off-vocal tracks into the Library, hides them when
// hide_tracks is enabled, keeps album-wide tag edits applied to hidden files,
// and reveals them again when unchecked.
// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn hide_tracks_imports_copies_hides_edits_and_unhides() {
    let tmp = Scratch::new("hide-tracks-ops");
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
        inbox_list.albums[0].id.clone(),
        HashMap::new(),
        HashMap::new(),
        None,
        None,
        None,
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
        None,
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

    // Unchecking hide_tracks reveals the off-vocal track again.
    let (resp, _) = patch_library_setup(
        &state,
        LibrarySetupPatch {
            hide_tracks: Some(HideTracksPatch {
                enabled: Some(false),
                patterns: None,
            }),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(!resp.setup.rules.hide_tracks.enabled);
    let unhidden = list_albums(
        &state,
        ListAlbumsParams {
            collection: Collection::Library,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(unhidden.albums[0].track_count, 2);
    assert_eq!(unhidden.albums[0].hidden_tracks, 0);
}
