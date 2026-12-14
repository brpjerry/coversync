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

// Bugs caught: 0, False positives: 0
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

    // 3. tools/list -> all 10 read-only tools present and annotated readOnlyHint: true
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
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    for expected in [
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
    ] {
        assert!(
            names.contains(&expected),
            "missing tool {expected}: {names:?}"
        );
    }
    for t in tools {
        assert_eq!(
            t["annotations"]["readOnlyHint"],
            json!(true),
            "tool {} should be readOnlyHint",
            t["name"]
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
