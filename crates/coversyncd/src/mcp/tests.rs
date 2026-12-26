use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use base64::Engine;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::auth::Scope;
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

fn setup_mcp_state(dir: &Path) -> (Shared, String, String, i64) {
    let inbox = dir.join("inbox");
    let library = dir.join("library");
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::create_dir_all(&library).unwrap();
    let state = test_state(dir);
    state
        .auth
        .store()
        .set_password_hash("$argon2id$v=19$m=19456,t=2,p=1$fake$hash", 1)
        .unwrap();
    let (manage_id, manage_token) = state
        .auth
        .store()
        .add_device("llm-client", Scope::Manage, 1)
        .unwrap();
    let (_, sync_token) = state
        .auth
        .store()
        .add_device("sync-only", Scope::Sync, 1)
        .unwrap();
    let mut inbox_setup = state.lib.inbox_setup().unwrap();
    inbox_setup.folder = Some(inbox.display().to_string());
    state.lib.set_inbox_setup(inbox_setup).unwrap();
    let mut lib_setup = state.lib.library_setup().unwrap();
    lib_setup.folder = Some(library.display().to_string());
    state.lib.set_library_setup(lib_setup).unwrap();
    (state, manage_token, sync_token, manage_id)
}

async fn post_mcp(
    router: &axum::Router,
    token: Option<&str>,
    host: &str,
    origin: Option<&str>,
    body: Value,
) -> (StatusCode, axum::http::HeaderMap, String) {
    let mut builder = Request::builder()
        .method("POST")
        .uri("/api/mcp")
        .header(header::HOST, host)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json, text/event-stream");
    if let Some(t) = token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    if let Some(o) = origin {
        builder = builder.header(header::ORIGIN, o);
    }
    let req = builder
        .body(Body::from(serde_json::to_vec(&body).unwrap()))
        .unwrap();
    let res = router.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = to_bytes(res.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    (status, headers, text)
}

/// Extract the final JSON-RPC response object from either `application/json`
/// or `text/event-stream` (`data: {...}`) responses.
fn parse_mcp_response(headers: &axum::http::HeaderMap, body: &str) -> Value {
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if ct.contains("text/event-stream") {
        let mut last = None;
        for line in body.lines() {
            if let Some(data) = line.strip_prefix("data:") {
                let data = data.trim();
                if !data.is_empty()
                    && let Ok(v) = serde_json::from_str::<Value>(data)
                    && (v.get("result").is_some() || v.get("error").is_some())
                {
                    last = Some(v);
                }
            }
        }
        last.unwrap_or_else(|| panic!("no JSON-RPC result in SSE stream: {body}"))
    } else {
        serde_json::from_str(body).unwrap_or_else(|e| panic!("invalid JSON response ({e}): {body}"))
    }
}

async fn call_tool(router: &axum::Router, token: &str, name: &str, arguments: Value) -> Value {
    let req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": name,
            "arguments": arguments,
        }
    });
    let (status, headers, body) = post_mcp(router, Some(token), "n5pro.internal", None, req).await;
    assert_eq!(status, StatusCode::OK, "tool {name} HTTP failure: {body}");
    let rpc = parse_mcp_response(&headers, &body);
    assert!(
        rpc.get("error").is_none(),
        "tool {name} JSON-RPC error: {rpc}"
    );
    rpc["result"].clone()
}

// Bugs caught: 1, False positives: 0
#[tokio::test]
async fn mcp_requires_manage_auth_and_enforces_origin() {
    let tmp = Scratch::new("auth-origin");
    let (state, manage_token, sync_token, manage_id) = setup_mcp_state(tmp.path());
    let router = app(state.clone());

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

    // Unauthenticated -> 401.
    let (status, _, _) = post_mcp(&router, None, "127.0.0.1:8770", None, init.clone()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Sync-only token -> 403 sync_only.
    let (status, _, body) = post_mcp(
        &router,
        Some(&sync_token),
        "127.0.0.1:8770",
        None,
        init.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body.contains("sync_only"), "body: {body}");

    // Cross-origin browser request -> 403 invalid_origin.
    let (status, _, body) = post_mcp(
        &router,
        Some(&manage_token),
        "n5pro.internal",
        Some("https://evil.example"),
        init.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body.contains("invalid_origin"), "body: {body}");

    // Origin: null -> 403 invalid_origin.
    let (status, _, _) = post_mcp(
        &router,
        Some(&manage_token),
        "n5pro.internal",
        Some("null"),
        init.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Matching Origin + Host -> 200.
    let (status, headers, _) = post_mcp(
        &router,
        Some(&manage_token),
        "n5pro.internal",
        Some("https://n5pro.internal"),
        init.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers
            .get("x-accel-buffering")
            .and_then(|v| v.to_str().ok()),
        Some("no")
    );
    assert_eq!(
        headers
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("private, no-store")
    );

    // Non-browser client (no Origin) with reverse-proxied Host -> 200.
    let (status, _, _) = post_mcp(
        &router,
        Some(&manage_token),
        "n5pro.internal",
        None,
        init.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Revoking the device immediately rejects the token with 401.
    state.auth.store().revoke_device(manage_id, 2).unwrap();
    let (status, _, _) = post_mcp(&router, Some(&manage_token), "n5pro.internal", None, init).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

// Bugs caught: 0, False positives: 1
#[tokio::test]
async fn mcp_handshake_lists_tools_resources_and_prompts() {
    let tmp = Scratch::new("handshake");
    let (state, token, _, _) = setup_mcp_state(tmp.path());
    state.lib.set_acoustid_key(Some("top-secret-9876")).unwrap();
    let router = app(state.clone());

    // 1. initialize
    let (status, headers, body) = post_mcp(
        &router,
        Some(&token),
        "n5pro.internal",
        None,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": { "name": "test-client", "version": "1.0" }
            }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let init = parse_mcp_response(&headers, &body);
    assert_eq!(init["result"]["serverInfo"]["name"], "coversync");
    assert!(init["result"]["capabilities"]["tools"].is_object());
    assert!(init["result"]["capabilities"]["resources"].is_object());
    assert!(init["result"]["capabilities"]["prompts"].is_object());

    // 2. notifications/initialized -> 202
    let (status, _, _) = post_mcp(
        &router,
        Some(&token),
        "n5pro.internal",
        None,
        json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);

    // 3. tools/list -> all 20 tools present with expected readOnly/destructive annotations
    let (status, headers, body) = post_mcp(
        &router,
        Some(&token),
        "n5pro.internal",
        None,
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let list = parse_mcp_response(&headers, &body);
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 21);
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
    let mutating = [
        "import_album",
        "undo_import",
        "undo_saves",
        "update_album_tags",
        "batch_update_albums",
        "delete_albums",
        "update_library_setup",
        "update_inbox_setup",
        "restructure_library",
        "trigger_rescan",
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
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    for expected in read_only.iter().chain(mutating.iter()) {
        assert!(
            names.contains(expected),
            "missing tool {expected}: {names:?}"
        );
    }
    for t in tools {
        let name = t["name"].as_str().unwrap();
        let want_ro = read_only.contains(&name);
        let want_dest = destructive.contains(&name);
        assert_eq!(
            t["annotations"]["readOnlyHint"],
            json!(want_ro),
            "unexpected readOnlyHint on {name}"
        );
        assert_eq!(
            t["annotations"]["destructiveHint"],
            json!(want_dest),
            "unexpected destructiveHint on {name}"
        );
    }

    // 4. resources/list and resources/read (including secret redaction)
    let (status, headers, body) = post_mcp(
        &router,
        Some(&token),
        "n5pro.internal",
        None,
        json!({ "jsonrpc": "2.0", "id": 3, "method": "resources/list", "params": {} }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let res_list = parse_mcp_response(&headers, &body);
    let uris: Vec<&str> = res_list["result"]["resources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["uri"].as_str().unwrap())
        .collect();
    assert_eq!(uris.len(), 4);
    for uri in uris {
        let (status, headers, body) = post_mcp(
            &router,
            Some(&token),
            "n5pro.internal",
            None,
            json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "resources/read",
                "params": { "uri": uri }
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "read {uri}: {body}");
        let read = parse_mcp_response(&headers, &body);
        let text = read["result"]["contents"][0]["text"].as_str().unwrap();
        assert!(!text.contains("top-secret"), "AcoustID key leaked in {uri}");
        if uri == "coversync://setup/inbox" {
            assert!(text.contains("9876"), "expected key_hint in inbox setup");
        }
    }

    // 5. prompts/list and prompts/get
    let (status, headers, body) = post_mcp(
        &router,
        Some(&token),
        "n5pro.internal",
        None,
        json!({ "jsonrpc": "2.0", "id": 5, "method": "prompts/list", "params": {} }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let prompts = parse_mcp_response(&headers, &body);
    assert_eq!(prompts["result"]["prompts"].as_array().unwrap().len(), 3);

    let (status, headers, body) = post_mcp(
        &router,
        Some(&token),
        "n5pro.internal",
        None,
        json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "prompts/get",
            "params": {
                "name": "organize_collection",
                "arguments": { "goal": "Group Studio Ghibli OSTs" }
            }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let prompt = parse_mcp_response(&headers, &body);
    let msg = prompt["result"]["messages"][0]["content"]["text"]
        .as_str()
        .unwrap();
    assert!(msg.contains("Studio Ghibli OSTs"));
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn mcp_read_tools_end_to_end_including_cover_images() {
    let tmp = Scratch::new("read-tools");
    let (state, token, _, _) = setup_mcp_state(tmp.path());
    let inbox = tmp.path().join("inbox");
    let png = tiny_png();

    flac(
        &inbox.join("Album1/01.flac"),
        &[
            "ALBUM=Neon Skyline",
            "ALBUMARTIST=Synthwave",
            "ARTIST=Synthwave",
            "TITLE=Midnight Drive",
            "TRACKNUMBER=1",
            "DATE=2024",
            "GENRE=Synthwave;Electronic",
        ],
    );
    flac(
        &inbox.join("Album1/02.flac"),
        &[
            "ALBUM=Neon Skyline",
            "ALBUMARTIST=Synthwave",
            "ARTIST=Guest Vocal",
            "TITLE=Afterglow",
            "TRACKNUMBER=2",
            "DATE=2024",
            "GENRE=Synthwave;Electronic",
        ],
    );
    std::fs::write(inbox.join("Album1/cover.png"), &png).unwrap();
    coversync_core::scan::scan(&state.lib, &state.covers, &state.roots(), &state.progress).unwrap();

    let router = app(state.clone());

    // get_status
    let status_res = call_tool(&router, &token, "get_status", json!({})).await;
    let status_json: Value =
        serde_json::from_str(status_res["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(status_json["counts"]["inbox_albums"], 1);

    // get_setup (invalid section returns isError: true)
    let bad_setup = call_tool(&router, &token, "get_setup", json!({ "section": "bogus" })).await;
    assert_eq!(bad_setup["isError"], json!(true));

    // list_albums
    let listed = call_tool(
        &router,
        &token,
        "list_albums",
        json!({ "collection": "inbox", "query": "Midnight" }),
    )
    .await;
    let list_json: Value =
        serde_json::from_str(listed["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(list_json["total"], 1);
    let album_id = list_json["albums"][0]["id"].as_str().unwrap().to_string();

    // list_tag_values
    let facets = call_tool(
        &router,
        &token,
        "list_tag_values",
        json!({ "collection": "inbox", "kind": "genre" }),
    )
    .await;
    let facets_json: Value =
        serde_json::from_str(facets["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(facets_json["total_distinct"], 2);

    // get_album (compacted tags)
    let detail = call_tool(
        &router,
        &token,
        "get_album",
        json!({ "album_id": album_id }),
    )
    .await;
    let detail_json: Value =
        serde_json::from_str(detail["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(detail_json["tags"]["shared_tags"]["album"], "Neon Skyline");
    assert!(
        detail_json["tags"]["mixed_tags"]
            .as_array()
            .unwrap()
            .contains(&json!("artist"))
    );

    // get_album_cover returns text metadata + base64 ImageContent
    let cover = call_tool(
        &router,
        &token,
        "get_album_cover",
        json!({ "album_id": album_id, "size": 256 }),
    )
    .await;
    let blocks = cover["content"].as_array().unwrap();
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[0]["type"], "text");
    assert_eq!(blocks[1]["type"], "image");
    assert_eq!(blocks[1]["mimeType"], "image/jpeg");
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(blocks[1]["data"].as_str().unwrap())
        .unwrap();
    assert!(decoded.starts_with(&[0xFF, 0xD8]), "expected JPEG bytes");

    // get_inbox_coverage
    let cov = call_tool(&router, &token, "get_inbox_coverage", json!({})).await;
    let cov_json: Value =
        serde_json::from_str(cov["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(cov_json["albums"], 1);
    assert_eq!(cov_json["without_art"], 0);

    // preview_folder_structure
    let preview = call_tool(
        &router,
        &token,
        "preview_folder_structure",
        json!({ "structure": "{album_artist}/{year} - {album}/{track_number} - {title}" }),
    )
    .await;
    let prev_json: Value =
        serde_json::from_str(preview["content"][0]["text"].as_str().unwrap()).unwrap();
    assert!(prev_json["error"].is_null());
    assert!(!prev_json["examples"].as_array().unwrap().is_empty());

    // get_musicbrainz_cover served from cached mb_art without network calls
    let release_id = "11111111-2222-3333-4444-555555555555";
    std::fs::create_dir_all(&state.mb_art).unwrap();
    std::fs::write(state.mb_art.join(format!("{release_id}.png")), &png).unwrap();
    std::fs::write(
        state.mb_art.join(format!("{release_id}.json")),
        serde_json::to_vec(&json!({
            "width": 1,
            "height": 1,
            "extension": "png",
            "from": "release"
        }))
        .unwrap(),
    )
    .unwrap();
    let mb_cover = call_tool(
        &router,
        &token,
        "get_musicbrainz_cover",
        json!({ "release_id": release_id }),
    )
    .await;
    let mb_blocks = mb_cover["content"].as_array().unwrap();
    assert_eq!(mb_blocks.len(), 2);
    assert_eq!(mb_blocks[1]["type"], "image");
    assert_eq!(mb_blocks[1]["mimeType"], "image/png");

    // identify_album (untagged album finishes locally without network calls)
    flac(&inbox.join("Bare/01.flac"), &[]);
    coversync_core::scan::scan(&state.lib, &state.covers, &state.roots(), &state.progress).unwrap();
    let bare_list = call_tool(
        &router,
        &token,
        "list_albums",
        json!({ "collection": "inbox", "query": "Bare" }),
    )
    .await;
    let bare_json: Value =
        serde_json::from_str(bare_list["content"][0]["text"].as_str().unwrap()).unwrap();
    let bare_id = bare_json["albums"][0]["id"].as_str().unwrap().to_string();

    let id_req = json!({
        "jsonrpc": "2.0",
        "id": 9,
        "method": "tools/call",
        "params": {
            "name": "identify_album",
            "arguments": { "album_id": bare_id },
            "_meta": { "progressToken": "tok-1" }
        }
    });
    let (status, headers, body) =
        post_mcp(&router, Some(&token), "n5pro.internal", None, id_req).await;
    assert_eq!(status, StatusCode::OK, "identify_album: {body}");
    assert!(
        body.contains("notifications/progress"),
        "expected SSE progress notifications on identify_album with progressToken: {body}"
    );
    let rpc = parse_mcp_response(&headers, &body);
    assert_eq!(rpc["result"]["isError"], json!(false));
    let id_out: Value =
        serde_json::from_str(rpc["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert!(id_out["candidates"].is_array());
}

// Bugs caught: 0, False positives: 0
#[test]
fn compact_identification_hoists_shared_suggestions_to_album_level() {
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

    let compact = super::tools::compact_identification(id);
    assert_eq!(compact.album_suggestions.len(), 1);
    assert_eq!(compact.album_suggestions[0].kind, "album");
    assert_eq!(compact.album_suggestions[0].value, "Canonical");
    assert_eq!(compact.tracks.len(), 2);
    assert_eq!(compact.tracks[0].suggestions.len(), 1);
    assert_eq!(compact.tracks[0].suggestions[0].kind, "title");
    assert_eq!(compact.tracks[1].suggestions.len(), 1);
    assert_eq!(compact.tracks[1].suggestions[0].kind, "title");
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn mcp_import_tag_edit_batch_and_undo_round_trip() {
    let tmp = Scratch::new("mcp-mutations");
    let (state, token, _, _) = setup_mcp_state(tmp.path());
    let inbox = tmp.path().join("inbox");
    let png = tiny_png();

    // Require genre + art so plan_import exercises both missing tags and art.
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
    std::fs::write(inbox.join("Second/cover.png"), &png).unwrap();
    coversync_core::scan::scan(&state.lib, &state.covers, &state.roots(), &state.progress).unwrap();

    // Cache a MusicBrainz release cover for First (no network call needed).
    let release_id = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
    std::fs::create_dir_all(&state.mb_art).unwrap();
    std::fs::write(state.mb_art.join(format!("{release_id}.png")), &png).unwrap();
    std::fs::write(
        state.mb_art.join(format!("{release_id}.json")),
        serde_json::to_vec(&json!({
            "width": 1,
            "height": 1,
            "extension": "png",
            "from": "release"
        }))
        .unwrap(),
    )
    .unwrap();

    let router = app(state.clone());

    let listed = call_tool(
        &router,
        &token,
        "list_albums",
        json!({ "collection": "inbox", "sort": "title" }),
    )
    .await;
    let list_json: Value =
        serde_json::from_str(listed["content"][0]["text"].as_str().unwrap()).unwrap();
    let first_id = list_json["albums"][0]["id"].as_str().unwrap().to_string();
    let second_id = list_json["albums"][1]["id"].as_str().unwrap().to_string();

    // plan_import without edits is not ready.
    let plan_bad = call_tool(
        &router,
        &token,
        "plan_import",
        json!({ "album_id": first_id }),
    )
    .await;
    let plan_bad_json: Value =
        serde_json::from_str(plan_bad["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(plan_bad_json["ready"], json!(false));

    // plan_import with genre + cached musicbrainz_art is ready.
    let plan_ok = call_tool(
        &router,
        &token,
        "plan_import",
        json!({
            "album_id": first_id,
            "album_tags": { "genre": "Electronic" },
            "musicbrainz_art": release_id,
        }),
    )
    .await;
    let plan_ok_json: Value =
        serde_json::from_str(plan_ok["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(plan_ok_json["ready"], json!(true));

    // import_album executes both imports.
    let imp1 = call_tool(
        &router,
        &token,
        "import_album",
        json!({
            "album_id": first_id,
            "album_tags": { "genre": "Electronic" },
            "musicbrainz_art": release_id,
        }),
    )
    .await;
    assert_eq!(imp1["isError"], json!(false));
    let imp1_json: Value =
        serde_json::from_str(imp1["content"][0]["text"].as_str().unwrap()).unwrap();
    let lib1_id = imp1_json["album_id"].as_str().unwrap().to_string();

    let imp2 = call_tool(
        &router,
        &token,
        "import_album",
        json!({ "album_id": second_id }),
    )
    .await;
    assert_eq!(imp2["isError"], json!(false));
    let imp2_json: Value =
        serde_json::from_str(imp2["content"][0]["text"].as_str().unwrap()).unwrap();
    let lib2_id = imp2_json["album_id"].as_str().unwrap().to_string();

    // Fetch current version and track id for lib1.
    let detail = call_tool(&router, &token, "get_album", json!({ "album_id": lib1_id })).await;
    let detail_json: Value =
        serde_json::from_str(detail["content"][0]["text"].as_str().unwrap()).unwrap();
    let ver1 = detail_json["version"].as_str().unwrap().to_string();
    let track1_id = detail_json["tracks"][0]["id"].as_i64().unwrap();
    let orig_path = state.lib.track_path(track1_id).unwrap().unwrap();

    // Invalid track_tags key returns tool error.
    let bad_track = call_tool(
        &router,
        &token,
        "update_album_tags",
        json!({
            "album_id": lib1_id,
            "version": ver1,
            "track_tags": { "not-a-number": { "title": "X" } }
        }),
    )
    .await;
    assert_eq!(bad_track["isError"], json!(true));

    // Dry-run rename previews moves without touching disk.
    let dry = call_tool(
        &router,
        &token,
        "update_album_tags",
        json!({
            "album_id": lib1_id,
            "version": ver1,
            "album_tags": { "album": "Renamed Light" },
            "track_tags": { track1_id.to_string(): { "title": "Intro" } },
            "dry_run": true
        }),
    )
    .await;
    assert_eq!(dry["isError"], json!(false));
    let dry_json: Value =
        serde_json::from_str(dry["content"][0]["text"].as_str().unwrap()).unwrap();
    assert!(!dry_json["planned_moves"].as_array().unwrap().is_empty());
    assert!(orig_path.exists());

    // Real write updates tags, moves files, and broadcasts Notice::AlbumChanged.
    let mut events = state.events.subscribe();
    let saved = call_tool(
        &router,
        &token,
        "update_album_tags",
        json!({
            "album_id": lib1_id,
            "version": ver1,
            "album_tags": { "album": "Renamed Light" },
            "track_tags": { track1_id.to_string(): { "title": "Intro" } }
        }),
    )
    .await;
    assert_eq!(saved["isError"], json!(false));
    let saved_json: Value =
        serde_json::from_str(saved["content"][0]["text"].as_str().unwrap()).unwrap();
    let renamed_id = saved_json["album_id"].as_str().unwrap().to_string();
    assert!(!orig_path.exists());
    let mut saw_change = false;
    while let Ok(notice) = events.try_recv() {
        if matches!(notice, crate::events::Notice::AlbumChanged { .. }) {
            saw_change = true;
        }
    }
    assert!(saw_change);

    // Stale version returns structured conflict with current album.
    let conflict = call_tool(
        &router,
        &token,
        "update_album_tags",
        json!({
            "album_id": renamed_id,
            "version": ver1,
            "album_tags": { "genre": "Jazz" }
        }),
    )
    .await;
    assert_eq!(conflict["isError"], json!(true));
    let conflict_json: Value =
        serde_json::from_str(conflict["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(conflict_json["conflict"], json!(true));
    assert!(conflict_json["album"].is_object());

    // batch_update_albums applies across both Library albums (and emits progress when requested).
    let batch_req = json!({
        "jsonrpc": "2.0",
        "id": 12,
        "method": "tools/call",
        "params": {
            "name": "batch_update_albums",
            "arguments": {
                "album_ids": [renamed_id, lib2_id],
                "album_tags": { "genre": "Pop" },
                "dry_run": false
            },
            "_meta": { "progressToken": "batch-tok-1" }
        }
    });
    let (status, headers, raw_batch_body) =
        post_mcp(&router, Some(&token), "n5pro.internal", None, batch_req).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "batch_update_albums: {raw_batch_body}"
    );
    assert!(
        raw_batch_body.contains("notifications/progress"),
        "expected SSE progress notifications on batch_update_albums: {raw_batch_body}"
    );
    let batch = parse_mcp_response(&headers, &raw_batch_body)["result"].clone();
    assert_eq!(batch["isError"], json!(false));
    let batch_json: Value =
        serde_json::from_str(batch["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(batch_json["updated"], 1);
    assert_eq!(batch_json["unchanged"], 1);
    assert_eq!(batch_json["failed"], 0);

    // undo_import fails on stale version, succeeds with current version.
    let after = call_tool(&router, &token, "get_album", json!({ "album_id": lib2_id })).await;
    let after_json: Value =
        serde_json::from_str(after["content"][0]["text"].as_str().unwrap()).unwrap();
    let ver2 = after_json["version"].as_str().unwrap().to_string();

    let bad_undo = call_tool(
        &router,
        &token,
        "undo_import",
        json!({ "album_id": lib2_id, "version": "stale" }),
    )
    .await;
    assert_eq!(bad_undo["isError"], json!(true));

    let undone = call_tool(
        &router,
        &token,
        "undo_import",
        json!({ "album_id": lib2_id, "version": ver2 }),
    )
    .await;
    assert_eq!(undone["isError"], json!(false));
    assert!(state.lib.album(&lib2_id).unwrap().is_none());
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn mcp_setup_patch_restructure_rescan_and_delete() {
    let tmp = Scratch::new("mcp-maintenance");
    let (state, token, _, _) = setup_mcp_state(tmp.path());
    state
        .lib
        .set_acoustid_key(Some("keep-secret-4321"))
        .unwrap();
    let inbox = tmp.path().join("inbox");
    let trash_dir = tmp.path().join("trash");
    std::fs::create_dir_all(&trash_dir).unwrap();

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
    let router = app(state.clone());

    // trigger_rescan(wait: false) returns an explicit queued acknowledgement.
    let queued = call_tool(&router, &token, "trigger_rescan", json!({})).await;
    assert_eq!(queued["isError"], json!(false));
    let queued_json: Value =
        serde_json::from_str(queued["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(queued_json["queued"], json!(true));

    // trigger_rescan(wait: true) with a progressToken emits SSE progress frames and indexes the file.
    let scan_req = json!({
        "jsonrpc": "2.0",
        "id": 10,
        "method": "tools/call",
        "params": {
            "name": "trigger_rescan",
            "arguments": { "wait": true },
            "_meta": { "progressToken": "scan-tok-1" }
        }
    });
    let (status, headers, raw_scan_body) =
        post_mcp(&router, Some(&token), "n5pro.internal", None, scan_req).await;
    assert_eq!(status, StatusCode::OK, "trigger_rescan: {raw_scan_body}");
    assert!(
        raw_scan_body.contains("notifications/progress"),
        "expected SSE progress notifications on trigger_rescan: {raw_scan_body}"
    );
    let scan_rpc = parse_mcp_response(&headers, &raw_scan_body);
    let scan_res = &scan_rpc["result"];
    assert_eq!(scan_res["isError"], json!(false));
    let scan_json: Value =
        serde_json::from_str(scan_res["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(scan_json["running"], json!(false));
    assert_eq!(scan_json["albums"], 1);

    let list_json: Value = serde_json::from_str(
        call_tool(
            &router,
            &token,
            "list_albums",
            json!({ "collection": "inbox" }),
        )
        .await["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    let inbox_id = list_json["albums"][0]["id"].as_str().unwrap().to_string();

    // Import into Library so we can test restructure_library.
    let imp = call_tool(
        &router,
        &token,
        "import_album",
        json!({ "album_id": inbox_id }),
    )
    .await;
    assert_eq!(imp["isError"], json!(false));

    // Patch Library setup: add collection, partial art patch, and new structure.
    let setup_res = call_tool(
        &router,
        &token,
        "update_library_setup",
        json!({
            "add_collections": ["Soundtracks"],
            "art": { "required": true },
            "structure": "{album_artist}/{year} - {album}/{track_number} - {title}"
        }),
    )
    .await;
    assert_eq!(setup_res["isError"], json!(false));
    let setup_json: Value =
        serde_json::from_str(setup_res["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        setup_json["setup"]["rules"]["collections"],
        json!(["Soundtracks"])
    );
    assert_eq!(setup_json["setup"]["rules"]["art"]["required"], json!(true));
    // Untouched nested art field stays at its existing value ("cover").
    assert_eq!(
        setup_json["setup"]["rules"]["art"]["file_name"],
        json!("cover")
    );

    // restructure_library defaults to dry_run: true.
    let preview = call_tool(&router, &token, "restructure_library", json!({})).await;
    let preview_json: Value =
        serde_json::from_str(preview["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(preview_json["dry_run"], json!(true));
    assert_eq!(preview_json["preview"]["misplaced_count"], 1);

    // Apply restructure_library with dry_run: false.
    let applied = call_tool(
        &router,
        &token,
        "restructure_library",
        json!({ "dry_run": false }),
    )
    .await;
    let applied_json: Value =
        serde_json::from_str(applied["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(applied_json["restructured"]["albums"], 1);

    // Add two fresh Inbox albums to test delete_albums guard + trash mode.
    flac(
        &inbox.join("DelA/01.flac"),
        &["ALBUM=DelA", "ARTIST=X", "TITLE=T"],
    );
    flac(
        &inbox.join("DelB/01.flac"),
        &["ALBUM=DelB", "ARTIST=Y", "TITLE=T"],
    );
    call_tool(&router, &token, "trigger_rescan", json!({ "wait": true })).await;
    let inbox_after: Value = serde_json::from_str(
        call_tool(
            &router,
            &token,
            "list_albums",
            json!({ "collection": "inbox", "sort": "title" }),
        )
        .await["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    let del_a = inbox_after["albums"][0]["id"].as_str().unwrap().to_string();
    let del_b = inbox_after["albums"][1]["id"].as_str().unwrap().to_string();

    // Refuses unknown fields on mutating tools (e.g. accidental dry_run on delete_albums).
    let bad_field = call_tool(
        &router,
        &token,
        "delete_albums",
        json!({ "album_ids": [del_a], "dry_run": true }),
    )
    .await;
    assert_eq!(bad_field["isError"], json!(true));
    assert!(
        bad_field["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("unknown field"),
        "expected unknown field error, got: {bad_field}"
    );
    assert!(inbox.join("DelA/01.flac").exists());

    // Refuses permanent delete without confirm_permanent: true.
    let refused = call_tool(
        &router,
        &token,
        "delete_albums",
        json!({ "album_ids": [del_a] }),
    )
    .await;
    assert_eq!(refused["isError"], json!(true));
    assert!(inbox.join("DelA/01.flac").exists());

    // Permanent delete succeeds with confirm_permanent: true.
    let perm = call_tool(
        &router,
        &token,
        "delete_albums",
        json!({ "album_ids": [del_a], "confirm_permanent": true }),
    )
    .await;
    assert_eq!(perm["isError"], json!(false));
    assert!(!inbox.join("DelA/01.flac").exists());

    // Patch Inbox setup: configure trash + toggle prefer_english without losing AcoustID key.
    let inbox_patch = call_tool(
        &router,
        &token,
        "update_inbox_setup",
        json!({
            "trash": trash_dir.display().to_string(),
            "suggestions": { "prefer_english": true }
        }),
    )
    .await;
    assert_eq!(inbox_patch["isError"], json!(false));
    let inbox_patch_json: Value =
        serde_json::from_str(inbox_patch["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(inbox_patch_json["suggest"]["key_hint"], json!("4321"));
    assert_eq!(
        state.lib.acoustid_key().unwrap().as_deref(),
        Some("keep-secret-4321")
    );

    // With trash configured, delete_albums moves DelB to trash without confirm_permanent.
    let trashed = call_tool(
        &router,
        &token,
        "delete_albums",
        json!({ "album_ids": [del_b] }),
    )
    .await;
    assert_eq!(trashed["isError"], json!(false));
    let trashed_json: Value =
        serde_json::from_str(trashed["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(trashed_json["trashed"], json!(true));
    assert!(trash_dir.join("DelB/01.flac").exists());
}
