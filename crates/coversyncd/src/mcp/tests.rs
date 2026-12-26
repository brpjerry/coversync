use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use base64::Engine;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::auth::Scope;
use crate::events::Notice;
use crate::{Shared, app, test_state};

static SEQ: AtomicU64 = AtomicU64::new(0);

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("coversyncd-mcp-{name}-{}-{n}", std::process::id()));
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

/// Minimal valid FLAC file with Vorbis comments.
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

/// Valid 1x1 red PNG image bytes (for cover art tests).
fn tiny_png() -> Vec<u8> {
    // 1x1 RGB red PNG generated with standard deflate/CRC.
    let img = coversync_core::art::Art::new(
        base64::engine::general_purpose::STANDARD
            .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==")
            .unwrap(),
    )
    .unwrap();
    img.file_bytes().unwrap()
}

/// Keep a MusicBrainz cover for `release`, so that no test downloads one.
fn cache_mb_cover(state: &Shared, release: &str) {
    let about = json!({ "width": 1, "height": 1, "extension": "png", "from": "release" });
    std::fs::create_dir_all(&state.mb_art).unwrap();
    std::fs::write(state.mb_art.join(format!("{release}.png")), tiny_png()).unwrap();
    std::fs::write(
        state.mb_art.join(format!("{release}.json")),
        about.to_string(),
    )
    .unwrap();
}

fn setup_mcp_state(dir: &Path) -> (Shared, Client) {
    let inbox = dir.join("inbox");
    let library = dir.join("library");
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::create_dir_all(&library).unwrap();
    let state = test_state(dir);
    let store = state.auth.store();
    store
        .set_password_hash("$argon2id$v=19$m=19456,t=2,p=1$fake$hash", 1)
        .unwrap();
    let (_, token) = store.add_device("llm-client", Scope::Manage, 1).unwrap();
    let mut inbox_setup = state.lib.inbox_setup().unwrap();
    inbox_setup.folder = Some(inbox.display().to_string());
    state.lib.set_inbox_setup(inbox_setup).unwrap();
    let mut lib_setup = state.lib.library_setup().unwrap();
    lib_setup.folder = Some(library.display().to_string());
    state.lib.set_library_setup(lib_setup).unwrap();
    let router = app(state.clone());
    (state, Client { router, token })
}

async fn post_mcp(
    router: &axum::Router,
    token: Option<&str>,
    origin: Option<&str>,
    body: Value,
) -> (StatusCode, String) {
    let mut builder = Request::builder()
        .method("POST")
        .uri("/api/mcp")
        .header(header::HOST, "n5pro.internal")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json, text/event-stream");
    if let Some(t) = token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    if let Some(o) = origin {
        builder = builder.header(header::ORIGIN, o);
    }
    let req = builder.body(Body::from(body.to_string())).unwrap();
    let res = router.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = to_bytes(res.into_body(), usize::MAX).await.unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

/// An MCP client that may manage the server.
struct Client {
    router: axum::Router,
    token: String,
}

impl Client {
    /// The result of a request, and whether progress came before it.
    async fn send(&self, method: &str, params: Value) -> (Value, bool) {
        let req = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        let (status, body) = post_mcp(&self.router, Some(&self.token), None, req).await;
        assert_eq!(status, StatusCode::OK, "{method} {params}: {body}");
        // A reply is JSON, or a stream of events with the result in the last.
        let mut messages: Vec<Value> = match serde_json::from_str(&body) {
            Ok(reply) => vec![reply],
            Err(_) => body
                .lines()
                .filter_map(|line| serde_json::from_str(line.strip_prefix("data:")?).ok())
                .collect(),
        };
        let mut reply = messages.pop().unwrap_or_default();
        assert!(reply["result"].is_object(), "{method} {params}: {body}");
        let progress = messages
            .iter()
            .any(|m| m["method"] == "notifications/progress");
        (reply["result"].take(), progress)
    }

    async fn request(&self, method: &str, params: Value) -> Value {
        self.send(method, params).await.0
    }

    /// Call a tool that may refuse.
    async fn call_tool(&self, name: &str, arguments: Value) -> Value {
        let params = json!({ "name": name, "arguments": arguments });
        self.request("tools/call", params).await
    }

    /// The JSON a tool answers with.
    async fn tool(&self, name: &str, arguments: Value) -> Value {
        parsed(name, self.call_tool(name, arguments).await)
    }

    /// The same for a call that asks for progress and has to get some.
    async fn tool_with_progress(&self, name: &str, arguments: Value) -> Value {
        let params = json!({
            "name": name,
            "arguments": arguments,
            "_meta": { "progressToken": "token" }
        });
        let (result, progress) = self.send("tools/call", params).await;
        assert!(progress, "no progress from {name}");
        parsed(name, result)
    }
}

fn parsed(name: &str, result: Value) -> Value {
    assert_eq!(result["isError"], false, "{name}: {result}");
    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
}

/// The ID of an album in a reply of `list_albums`.
fn album_id(list: &Value, index: usize) -> String {
    list["albums"][index]["id"].as_str().unwrap().to_string()
}

// Bugs caught: 1, False positives: 0
#[tokio::test]
async fn mcp_requires_manage_auth_and_enforces_origin() {
    let tmp = Scratch::new("auth-origin");
    let (state, client) = setup_mcp_state(tmp.path());
    let store = state.auth.store();
    let (id, manage) = store.add_device("other", Scope::Manage, 1).unwrap();
    let (_, sync) = store.add_device("sync-only", Scope::Sync, 1).unwrap();
    let init = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": { "name": "test", "version": "1.0" }
        }
    });
    let send = |token, origin| post_mcp(&client.router, token, origin, init.clone());

    assert_eq!(send(None, None).await.0, StatusCode::UNAUTHORIZED);
    let (status, body) = send(Some(&sync), None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body.contains("sync_only"), "body: {body}");

    // Requests of web pages are refused; other programs send no Origin.
    for origin in ["https://evil.example", "null"] {
        let (status, _) = send(Some(&manage), Some(origin)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{origin}");
    }
    assert_eq!(send(Some(&manage), None).await.0, StatusCode::OK);

    // A revoked token stops working at once.
    store.revoke_device(id, 2).unwrap();
    let (status, _) = send(Some(&manage), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

// Bugs caught: 0, False positives: 1
#[tokio::test]
async fn mcp_handshake_lists_tools_resources_and_prompts() {
    let tmp = Scratch::new("handshake");
    let (state, client) = setup_mcp_state(tmp.path());
    state.lib.set_acoustid_key(Some("top-secret-9876")).unwrap();

    let init = client
        .request(
            "initialize",
            json!({
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": { "name": "test-client", "version": "1.0" }
            }),
        )
        .await;
    assert_eq!(init["serverInfo"]["name"], "coversync");
    for capability in ["tools", "resources", "prompts"] {
        assert!(init["capabilities"][capability].is_object(), "{capability}");
    }
    let initialized = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
    let (status, _) = post_mcp(&client.router, Some(&client.token), None, initialized).await;
    assert_eq!(status, StatusCode::ACCEPTED);

    // Clients ask before a tool that destroys, and may not before one that reads.
    let list = client.request("tools/list", json!({})).await;
    let tools = list["tools"].as_array().unwrap();
    let read_only = [
        "get_status",
        "get_setup",
        "list_albums",
        "list_tag_values",
        "get_album",
        "get_album_cover",
        "get_inbox_coverage",
        "identify_album",
        "get_musicbrainz_cover",
        "preview_folder_structure",
        "plan_import",
    ];
    let destructive = [
        "undo_import",
        "undo_saves",
        "update_album_tags",
        "batch_update_albums",
        "delete_albums",
        "update_library_setup",
        "update_inbox_setup",
    ];
    for expected in read_only.iter().chain(&destructive) {
        assert!(tools.iter().any(|t| t["name"] == *expected), "{expected}");
    }
    for t in tools {
        let name = t["name"].as_str().unwrap();
        let marks = &t["annotations"];
        assert_eq!(marks["readOnlyHint"], read_only.contains(&name), "{name}");
        assert_eq!(
            marks["destructiveHint"],
            destructive.contains(&name),
            "{name}"
        );
    }

    // The AcoustID key is never sent, only its end.
    let list = client.request("resources/list", json!({})).await;
    let resources = list["resources"].as_array().unwrap();
    assert_eq!(resources.len(), 3);
    for resource in resources {
        let uri = resource["uri"].as_str().unwrap();
        let read = client
            .request("resources/read", json!({ "uri": uri }))
            .await;
        let text = read["contents"][0]["text"].as_str().unwrap();
        assert!(!text.contains("top-secret"), "AcoustID key leaked in {uri}");
        if uri == "coversync://setup/inbox" {
            assert!(text.contains("9876"), "expected key_hint in inbox setup");
        }
    }

    let list = client.request("prompts/list", json!({})).await;
    assert_eq!(list["prompts"].as_array().unwrap().len(), 3);
    let prompt = client
        .request(
            "prompts/get",
            json!({
                "name": "organize_collection",
                "arguments": { "goal": "Group Studio Ghibli OSTs" }
            }),
        )
        .await;
    let text = prompt["messages"][0]["content"]["text"].as_str().unwrap();
    assert!(text.contains("Studio Ghibli OSTs"));
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn mcp_read_tools_end_to_end_including_cover_images() {
    let tmp = Scratch::new("read-tools");
    let (state, client) = setup_mcp_state(tmp.path());
    let inbox = tmp.path().join("inbox");
    let track = |file: &str, artist: &str, title: &str, number: &str| {
        flac(
            &inbox.join("Album1").join(file),
            &[
                "ALBUM=Neon Skyline",
                "ALBUMARTIST=Synthwave",
                artist,
                title,
                number,
                "DATE=2024",
                "GENRE=Synthwave;Electronic",
            ],
        );
    };
    track(
        "01.flac",
        "ARTIST=Synthwave",
        "TITLE=Midnight Drive",
        "TRACKNUMBER=1",
    );
    track(
        "02.flac",
        "ARTIST=Guest Vocal",
        "TITLE=Afterglow",
        "TRACKNUMBER=2",
    );
    std::fs::write(inbox.join("Album1/cover.png"), tiny_png()).unwrap();
    crate::scan_now(&state);

    let status = client.tool("get_status", json!({})).await;
    assert_eq!(status["counts"]["inbox_albums"], 1);
    let refused = client
        .call_tool("get_setup", json!({ "section": "bogus" }))
        .await;
    assert_eq!(refused["isError"], true);

    let list = client
        .tool(
            "list_albums",
            json!({ "collection": "inbox", "query": "Midnight" }),
        )
        .await;
    assert_eq!(list["total"], 1);
    let neon = album_id(&list, 0);

    let genres = client
        .tool(
            "list_tag_values",
            json!({ "collection": "inbox", "kind": "genre" }),
        )
        .await;
    assert_eq!(genres["total_distinct"], 2);

    let detail = client.tool("get_album", json!({ "album_id": neon })).await;
    assert_eq!(detail["tags"]["shared_tags"]["album"], "Neon Skyline");
    let mixed = detail["tags"]["mixed_tags"].as_array().unwrap();
    assert!(mixed.contains(&json!("artist")));

    // A cover comes as text about it and the picture.
    let cover = client
        .call_tool("get_album_cover", json!({ "album_id": neon, "size": 256 }))
        .await;
    let blocks = cover["content"].as_array().unwrap();
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[0]["type"], "text");
    assert_eq!(blocks[1]["type"], "image");
    assert_eq!(blocks[1]["mimeType"], "image/jpeg");
    let picture = base64::engine::general_purpose::STANDARD
        .decode(blocks[1]["data"].as_str().unwrap())
        .unwrap();
    assert!(picture.starts_with(&[0xFF, 0xD8]), "expected JPEG bytes");

    let coverage = client.tool("get_inbox_coverage", json!({})).await;
    assert_eq!(coverage["albums"], 1);
    assert_eq!(coverage["without_art"], 0);

    let preview = client
        .tool(
            "preview_folder_structure",
            json!({ "structure": "{album_artist}/{year} - {album}/{track_number} - {title}" }),
        )
        .await;
    assert!(preview["error"].is_null());
    assert!(!preview["examples"].as_array().unwrap().is_empty());

    let release = "11111111-2222-3333-4444-555555555555";
    cache_mb_cover(&state, release);
    let cover = client
        .call_tool("get_musicbrainz_cover", json!({ "release_id": release }))
        .await;
    let blocks = cover["content"].as_array().unwrap();
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[1]["type"], "image");
    assert_eq!(blocks[1]["mimeType"], "image/png");

    // An album without tags is looked up without asking MusicBrainz.
    flac(&inbox.join("Bare/01.flac"), &[]);
    crate::scan_now(&state);
    let list = client
        .tool(
            "list_albums",
            json!({ "collection": "inbox", "query": "Bare" }),
        )
        .await;
    let found = client
        .tool_with_progress("identify_album", json!({ "album_id": album_id(&list, 0) }))
        .await;
    assert!(found["candidates"].is_array());
}

// Bugs caught: 0, False positives: 0
#[test]
fn identify_reply_moves_shared_suggestions_to_the_album() {
    use coversync_core::identify::{Identification, Method, Suggestion, TrackSuggestions, Via};

    let shared = Suggestion {
        kind: "album",
        current: Some("Old".into()),
        value: "Canonical".into(),
        original: None,
        romanizes: false,
        follows_artist: false,
    };
    let id = Identification {
        method: Method::Tags,
        release: None,
        candidates: vec![],
        fingerprinted: 0,
        recognized: 0,
        tracks: vec![
            TrackSuggestions {
                id: 1,
                via: Some(Via::Position),
                position: Some("1".into()),
                suggestions: vec![
                    shared.clone(),
                    Suggestion {
                        kind: "title",
                        current: Some("Track 1".into()),
                        value: "Opening".into(),
                        original: None,
                        romanizes: false,
                        follows_artist: false,
                    },
                ],
            },
            TrackSuggestions {
                id: 2,
                via: Some(Via::Position),
                position: Some("2".into()),
                suggestions: vec![
                    shared,
                    Suggestion {
                        kind: "title",
                        current: Some("Track 2".into()),
                        value: "Ending".into(),
                        original: None,
                        romanizes: false,
                        follows_artist: false,
                    },
                ],
            },
        ],
        missing: vec![],
        missing_discs: vec![],
        notes: vec![],
        romanization: None,
        saved: None,
        other_artist: None,
    };

    let reply = super::tools::identify_reply(id);
    assert_eq!(reply.album_suggestions.len(), 1);
    assert_eq!(reply.album_suggestions[0].kind, "album");
    assert_eq!(reply.album_suggestions[0].value, "Canonical");
    assert_eq!(reply.found.tracks.len(), 2);
    assert_eq!(reply.found.tracks[0].suggestions.len(), 1);
    assert_eq!(reply.found.tracks[0].suggestions[0].kind, "title");
    assert_eq!(reply.found.tracks[1].suggestions.len(), 1);
    assert_eq!(reply.found.tracks[1].suggestions[0].kind, "title");
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn mcp_import_tag_edit_batch_and_undo_round_trip() {
    let tmp = Scratch::new("mcp-mutations");
    let (state, client) = setup_mcp_state(tmp.path());
    let inbox = tmp.path().join("inbox");

    let mut lib_setup = state.lib.library_setup().unwrap();
    lib_setup.rules.required_tags = vec!["genre".into()];
    lib_setup.rules.art.required = true;
    state.lib.set_library_setup(lib_setup).unwrap();

    flac(
        &inbox.join("First/01.flac"),
        &[
            "ALBUM=First Light",
            "ALBUMARTIST=Unit",
            "ARTIST=Unit",
            "TITLE=Track One",
            "TRACKNUMBER=1",
            "DATE=2024",
        ],
    );
    flac(
        &inbox.join("Second/01.flac"),
        &[
            "ALBUM=Second Dawn",
            "ALBUMARTIST=Unit",
            "ARTIST=Unit",
            "TITLE=Track Two",
            "TRACKNUMBER=1",
            "DATE=2025",
            "GENRE=Pop",
        ],
    );
    std::fs::write(inbox.join("Second/cover.png"), tiny_png()).unwrap();
    crate::scan_now(&state);
    let release = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
    cache_mb_cover(&state, release);

    let list = client
        .tool(
            "list_albums",
            json!({ "collection": "inbox", "sort": "title" }),
        )
        .await;
    let (first, second) = (album_id(&list, 0), album_id(&list, 1));

    // The first album lacks a genre and a cover, and is imported with both.
    let plan = client
        .tool("plan_import", json!({ "album_id": first }))
        .await;
    assert_eq!(plan["ready"], false);
    let failing = plan["failing"].as_array().unwrap();
    assert!(failing.contains(&json!("genre")), "{failing:?}");
    let mut import = json!({ "album_id": first, "musicbrainz_art": release });
    let plan = client.tool("plan_import", import.clone()).await;
    assert_eq!(plan["ready"], false);
    import["album_tags"] = json!({ "genre": "Electronic" });
    let plan = client.tool("plan_import", import.clone()).await;
    assert_eq!(plan["ready"], true);
    let imported = client.tool("import_album", import).await;
    let first = imported["album_id"].as_str().unwrap();
    let imported = client
        .tool("import_album", json!({ "album_id": second }))
        .await;
    let second_in_library = imported["album_id"].as_str().unwrap();

    let detail = client.tool("get_album", json!({ "album_id": first })).await;
    let version = &detail["version"];
    let track = detail["tracks"][0]["id"].as_i64().unwrap();
    let path = state.lib.track_path(track).unwrap().unwrap();

    let refused = client
        .call_tool(
            "update_album_tags",
            json!({
                "album_id": first,
                "version": version,
                "track_tags": { "not-a-number": { "title": "X" } }
            }),
        )
        .await;
    assert_eq!(refused["isError"], true);

    // A dry run says what a save would do, and touches nothing.
    let mut edit = json!({
        "album_id": first,
        "version": version,
        "album_tags": { "album": "Renamed Light" },
        "track_tags": { track.to_string(): { "title": "Intro" } },
        "dry_run": true
    });
    let dry = client.tool("update_album_tags", edit.clone()).await;
    assert_eq!(dry["files_to_write"], 1);
    let moves = dry["planned_moves"].as_array().unwrap();
    assert_eq!(moves.len(), 2, "the track and its cover");
    assert!(moves[0]["to"].as_str().unwrap().contains("Renamed Light"));
    assert!(path.exists());

    let mut events = state.events.subscribe();
    edit.as_object_mut().unwrap().remove("dry_run");
    let saved = client.tool("update_album_tags", edit).await;
    assert_eq!(saved["files_written"], 1);
    assert_eq!(saved["files_moved"], 2, "the track and its cover");
    let renamed = &saved["album_id"];
    assert!(!path.exists());
    let mut notices = std::iter::from_fn(|| events.try_recv().ok());
    assert!(notices.any(|n| matches!(n, Notice::AlbumChanged { .. })));

    // An edit of what the album was before gets the album as it is now, also
    // when it names a track that has gone since.
    let stale = json!({
        "album_id": renamed,
        "version": version,
        "album_tags": { "genre": "Jazz" }
    });
    let mut gone = stale.clone();
    gone["track_tags"] = json!({ "999999": { "title": "Gone" } });
    for edit in [stale, gone] {
        let conflict = client.call_tool("update_album_tags", edit).await;
        assert_eq!(conflict["isError"], true);
        let conflict: Value =
            serde_json::from_str(conflict["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(conflict["conflict"], true);
        assert!(conflict["album"].is_object());
    }

    // The second album has the genre already.
    let batch = client
        .tool(
            "batch_update_albums",
            json!({
                "album_ids": [renamed, second_in_library, "nonexistent"],
                "album_tags": { "genre": "Pop" },
                "dry_run": true
            }),
        )
        .await;
    assert_eq!(batch["dry_run"], true);
    let statuses: Vec<_> = (0..3).map(|i| &batch["results"][i]["status"]).collect();
    assert_eq!(statuses, ["would_update", "unchanged", "failed"]);
    let counts = |b: &Value| ["updated", "unchanged", "failed"].map(|k| b[k].as_i64().unwrap());
    assert_eq!(counts(&batch), [1, 1, 1]);
    let batch = client
        .tool_with_progress(
            "batch_update_albums",
            json!({
                "album_ids": [renamed, second_in_library],
                "album_tags": { "genre": "Pop" },
                "dry_run": false
            }),
        )
        .await;
    assert_eq!(counts(&batch), [1, 1, 0]);

    // An import is undone only as the album was last seen.
    let detail = client
        .tool("get_album", json!({ "album_id": second_in_library }))
        .await;
    let refused = client
        .call_tool(
            "undo_import",
            json!({ "album_id": second_in_library, "version": "stale" }),
        )
        .await;
    assert_eq!(refused["isError"], true);
    let undone = client
        .tool(
            "undo_import",
            json!({ "album_id": second_in_library, "version": detail["version"] }),
        )
        .await;
    assert_eq!(undone["inbox_id"], second);
    assert!(state.lib.album(second_in_library).unwrap().is_none());
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn mcp_setup_patch_restructure_rescan_and_delete() {
    let tmp = Scratch::new("mcp-maintenance");
    let (state, client) = setup_mcp_state(tmp.path());
    state
        .lib
        .set_acoustid_key(Some("keep-secret-4321"))
        .unwrap();
    let inbox = tmp.path().join("inbox");
    let trash = tmp.path().join("trash");
    std::fs::create_dir_all(&trash).unwrap();
    flac(
        &inbox.join("MoveMe/01.flac"),
        &[
            "ALBUM=Drift",
            "ALBUMARTIST=Solo",
            "ARTIST=Solo",
            "TITLE=Pulse",
            "TRACKNUMBER=1",
            "DATE=2023",
        ],
    );

    let queued = client.tool("trigger_rescan", json!({})).await;
    assert_eq!(queued["queued"], true);
    let scan = client
        .tool_with_progress("trigger_rescan", json!({ "wait": true }))
        .await;
    assert_eq!(scan["running"], false);
    assert_eq!(scan["albums"], 1);

    let list = client
        .tool("list_albums", json!({ "collection": "inbox" }))
        .await;
    client
        .tool("import_album", json!({ "album_id": album_id(&list, 0) }))
        .await;

    let saved = client
        .tool(
            "update_library_setup",
            json!({
                "add_collections": ["Soundtracks"],
                "art": { "required": true },
                "structure": "{album_artist}/{year} - {album}/{track_number} - {title}"
            }),
        )
        .await;
    let rules = &saved["setup"]["rules"];
    assert_eq!(rules["collections"], json!(["Soundtracks"]));
    assert_eq!(rules["art"]["required"], true);
    assert_eq!(rules["art"]["file_name"], "cover", "not in the patch");

    // The new structure misplaces the album, until its files are moved.
    let preview = client.tool("restructure_library", json!({})).await;
    assert_eq!(preview["dry_run"], true);
    assert_eq!(preview["preview"]["misplaced_count"], 1);
    let album = &preview["preview"]["albums"][0];
    assert_eq!(album["title"], "Drift");
    let to = album["sample_moves"][0]["to"].as_str().unwrap();
    assert!(to.contains("2023 - Drift"), "{to}");
    let applied = client
        .tool("restructure_library", json!({ "dry_run": false }))
        .await;
    let done = &applied["restructured"];
    assert_eq!(done["albums"], 1);
    assert_eq!(done["files"], 1);
    assert_eq!(done["failed"], json!([]));
    let preview = client.tool("restructure_library", json!({})).await;
    assert_eq!(preview["preview"]["misplaced_count"], 0);

    let (a, b) = (inbox.join("DelA/01.flac"), inbox.join("DelB/01.flac"));
    flac(&a, &["ALBUM=DelA", "ARTIST=X", "TITLE=T"]);
    flac(&b, &["ALBUM=DelB", "ARTIST=Y", "TITLE=T"]);
    client.tool("trigger_rescan", json!({ "wait": true })).await;
    let list = client
        .tool(
            "list_albums",
            json!({ "collection": "inbox", "sort": "title" }),
        )
        .await;
    let (del_a, del_b) = (album_id(&list, 0), album_id(&list, 1));

    // A field the tool doesn't have is refused: this one's sender expects a
    // preview.
    let refused = client
        .call_tool(
            "delete_albums",
            json!({ "album_ids": [del_a], "dry_run": true }),
        )
        .await;
    assert_eq!(refused["isError"], true);
    let text = refused["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("unknown field"), "{text}");
    assert!(a.exists());

    // Without a trash folder, deleting for good has to be confirmed.
    let refused = client
        .call_tool("delete_albums", json!({ "album_ids": [del_a] }))
        .await;
    assert_eq!(refused["isError"], true);
    assert!(a.exists());
    let deleted = client
        .tool(
            "delete_albums",
            json!({ "album_ids": [del_a], "confirm_permanent": true }),
        )
        .await;
    assert_eq!(deleted["trashed"], false);
    assert_eq!(deleted["deleted"].as_array().unwrap().len(), 1);
    assert!(!a.exists());

    // A patch of the suggestions keeps the AcoustID key.
    let saved = client
        .tool(
            "update_inbox_setup",
            json!({
                "trash": trash.display().to_string(),
                "suggestions": { "prefer_english": true }
            }),
        )
        .await;
    assert_eq!(saved["suggest"]["key_hint"], "4321");
    let key = state.lib.acoustid_key().unwrap();
    assert_eq!(key.as_deref(), Some("keep-secret-4321"));

    let deleted = client
        .tool("delete_albums", json!({ "album_ids": [del_b] }))
        .await;
    assert_eq!(deleted["trashed"], true);
    assert_eq!(deleted["deleted"].as_array().unwrap().len(), 1);
    assert!(!b.exists());
    assert!(trash.join("DelB/01.flac").exists());
}
