//! End-to-end tests for `/api/sync/embedded_v1/`.

use std::collections::BTreeMap;
use std::io::{Cursor, Read};

use axum::http::{StatusCode, header};
use coversync_protocol::embedded::{
    BinaryPlanPage, EmbeddedSessionStart, HELLO_VERSION, InvalidateReply, InvalidateRequest,
    PREFIX, PULL_RES_MAGIC, PULL_STATUS_END, PULL_STATUS_GONE, PULL_STATUS_OK,
    PULL_STATUS_RESET_OFFSET, PullRequestItem, ReconcileHashEntry, ReconcileMode, ReconcileReply,
    decode_hex_hash, read_plan_page, read_reconcile_reply, read_verify_entry, read_verify_header,
    write_listed, write_pull_request, write_reconcile_hash,
};
use coversync_protocol::{
    Capabilities, Client, EndReport, Fact, FactsBatch, FactsReply, Marker, Op, Outcome, Reason,
    SessionStarted, Status,
};

use super::tests::{Daemon, json, retag, tags, write_track};
use crate::auth::store::Scope;

async fn body_bytes(res: axum::response::Response) -> (StatusCode, Vec<u8>) {
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap()
        .to_vec();
    (status, bytes)
}

async fn post_bin(d: &Daemon, path: &str, token: &str, data: Vec<u8>) -> (StatusCode, Vec<u8>) {
    let res = d
        .call(
            "POST",
            path,
            token,
            Some(data),
            &[(header::CONTENT_TYPE, "application/octet-stream")],
        )
        .await;
    body_bytes(res).await
}

fn parse_pull_response(bytes: &[u8]) -> Vec<(u8, Vec<u8>)> {
    let mut cur = Cursor::new(bytes);
    let mut magic = [0u8; 4];
    cur.read_exact(&mut magic).unwrap();
    assert_eq!(&magic, PULL_RES_MAGIC);
    let mut out = Vec::new();
    loop {
        let mut status = [0u8; 1];
        cur.read_exact(&mut status).unwrap();
        if status[0] == PULL_STATUS_END {
            break;
        }
        let mut len_buf = [0u8; 8];
        cur.read_exact(&mut len_buf).unwrap();
        let len = u64::from_le_bytes(len_buf) as usize;
        let mut payload = vec![0u8; len];
        cur.read_exact(&mut payload).unwrap();
        out.push((status[0], payload));
    }
    assert_eq!(cur.position() as usize, bytes.len());
    out
}

async fn fetch_full_plan(d: &Daemon, session: &str, token: &str) -> (BinaryPlanPage, Vec<Op>) {
    let mut after: Option<u64> = None;
    let mut first_page = None;
    let mut all_ops = Vec::new();
    loop {
        let url = match after {
            None => format!("{PREFIX}/sessions/{session}/plan"),
            Some(n) => format!("{PREFIX}/sessions/{session}/plan?after={n}"),
        };
        let (status, raw) = body_bytes(d.call("GET", &url, token, None, &[]).await).await;
        assert_eq!(status, StatusCode::OK);
        let page = read_plan_page(&mut Cursor::new(&raw)).unwrap();
        let next = page.next;
        all_ops.extend(page.ops.clone());
        if first_page.is_none() {
            first_page = Some(page);
        }
        match next {
            Some(n) => after = Some(n),
            None => break,
        }
    }
    (first_page.unwrap(), all_ops)
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn hello_advertises_embedded_v1_and_sync_token_is_scoped() {
    let d = Daemon::new();
    let (_, token) = d.device(Scope::Sync);

    let hello: serde_json::Value = json(d.call("GET", "/api/hello", "", None, &[]).await).await;
    let sync_versions: Vec<&str> = hello["sync"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(sync_versions.contains(&"1"));
    assert!(sync_versions.contains(&HELLO_VERSION));

    // Sync-only token can use embedded_v1 status and verify.
    let status: Status = json(
        d.call("GET", &format!("{PREFIX}/status"), &token, None, &[])
            .await,
    )
    .await;
    assert!(status.pending.files > 0);
    let (code, raw) = body_bytes(
        d.call("GET", &format!("{PREFIX}/verify"), &token, None, &[])
            .await,
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    let mut cur = Cursor::new(&raw);
    let hdr = read_verify_header(&mut cur).unwrap();
    assert_eq!(hdr.total_files, 0);
    assert_eq!(read_verify_entry(&mut cur).unwrap(), None);

    // Sync-only token is still barred from management endpoints.
    let (code, _) = body_bytes(d.call("GET", "/api/devices", &token, None, &[]).await).await;
    assert_eq!(code, StatusCode::FORBIDDEN);
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn embedded_initial_sync_pull_batch_and_verify_repair_flow() {
    let d = Daemon::new();
    let (device_id, token) = d.device(Scope::Sync);
    super::tests::covers_made(&d, &token).await;
    let expected_files = d.files();
    assert!(expected_files.len() >= 3);

    // 1. Start session (first sync requires reconcile).
    let start_req = EmbeddedSessionStart {
        client: Client {
            platform: "q2-os".into(),
            version: "0.1.0".into(),
        },
        capabilities: Capabilities {
            max_path_bytes: Some(4000),
            max_name_bytes: Some(255),
            case_insensitive: true,
            ..Default::default()
        },
        marker: None,
        check: false,
        reconcile_mode: ReconcileMode::Fast,
        free_bytes: Some(1 << 30),
        reason: Reason::User,
    };
    let started: SessionStarted = json(
        d.call(
            "POST",
            &format!("{PREFIX}/sessions"),
            &token,
            Some(serde_json::to_vec(&start_req).unwrap()),
            &[],
        )
        .await,
    )
    .await;
    assert_eq!(started.device, device_id);
    assert!(started.reconcile);

    // Plan before reconcile must be rejected with 409 reconcile_first.
    let (code, _) = body_bytes(
        d.call(
            "GET",
            &format!("{PREFIX}/sessions/{}/plan", started.session),
            &token,
            None,
            &[],
        )
        .await,
    )
    .await;
    assert_eq!(code, StatusCode::CONFLICT);

    // 2. Empty folder listing in Fast mode finishes in 1 RTT with Done.
    let (code, raw) = post_bin(
        &d,
        &format!("{PREFIX}/sessions/{}/reconcile?last=1", started.session),
        &token,
        Vec::new(),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    let ReconcileReply::Done(done) = read_reconcile_reply(&mut Cursor::new(&raw)).unwrap() else {
        panic!("expected immediate Done for empty folder");
    };
    let epoch = done.epoch.clone();
    assert_eq!(done.adopted, 0);

    // 3. Fetch binary plan and pull all Put files in a single batch stream.
    let (first_page, ops) = fetch_full_plan(&d, &started.session, &token).await;
    assert_eq!(first_page.header.totals.put as usize, expected_files.len());
    let puts: Vec<(String, String, u64)> = ops
        .iter()
        .filter_map(|op| match op {
            Op::Put {
                path, hash, size, ..
            } => Some((path.clone(), hash.clone(), *size)),
            _ => None,
        })
        .collect();
    assert_eq!(puts.len(), expected_files.len());

    let pull_items: Vec<PullRequestItem> = puts
        .iter()
        .map(|(_, hash, _)| PullRequestItem {
            hash: decode_hex_hash(hash).unwrap(),
            offset: 0,
        })
        .collect();
    let mut pull_req = Vec::new();
    write_pull_request(&mut pull_req, &pull_items).unwrap();
    let (code, raw) = post_bin(
        &d,
        &format!("{PREFIX}/sessions/{}/pull", started.session),
        &token,
        pull_req,
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    let received = parse_pull_response(&raw);
    assert_eq!(received.len(), puts.len());

    let mut local_files = BTreeMap::new();
    let mut facts = Vec::new();
    for ((path, hash, size), (status, bytes)) in puts.iter().zip(received) {
        assert_eq!(status, PULL_STATUS_OK);
        assert_eq!(bytes.len() as u64, *size);
        assert_eq!(blake3::hash(&bytes).to_hex().as_str(), hash.as_str());
        assert_eq!(expected_files.get(path).unwrap(), &bytes);
        local_files.insert(path.clone(), bytes);
        facts.push(Fact::Put {
            path: path.clone(),
            hash: hash.clone(),
            size: *size,
        });
    }

    // 4. Commit facts and end session.
    let reply: FactsReply = json(
        d.call(
            "POST",
            &format!("{PREFIX}/sessions/{}/facts", started.session),
            &token,
            Some(
                serde_json::to_vec(&FactsBatch {
                    done: facts,
                    failed: Vec::new(),
                    progress: None,
                    free_bytes: Some(1 << 30),
                })
                .unwrap(),
            ),
            &[],
        )
        .await,
    )
    .await;
    assert!(!reply.changed);

    let (code, _) = body_bytes(
        d.call(
            "POST",
            &format!("{PREFIX}/sessions/{}/end", started.session),
            &token,
            Some(
                serde_json::to_vec(&EndReport {
                    result: Outcome::Complete,
                    message: None,
                    files: puts.len() as u64,
                    bytes: first_page.header.totals.put_bytes,
                    seconds: 1,
                    free_bytes: Some(1 << 30),
                })
                .unwrap(),
            ),
            &[],
        )
        .await,
    )
    .await;
    assert_eq!(code, StatusCode::NO_CONTENT);

    // 5. Verify endpoint streams exact expected inventory with raw 32-byte BLAKE3 hashes.
    let (code, raw) = body_bytes(
        d.call("GET", &format!("{PREFIX}/verify"), &token, None, &[])
            .await,
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    let mut cur = Cursor::new(&raw);
    let vhdr = read_verify_header(&mut cur).unwrap();
    assert_eq!(vhdr.total_files as usize, local_files.len());
    let mut verified = 0usize;
    let mut corrupt_path = None;
    while let Some(entry) = read_verify_entry(&mut cur).unwrap() {
        let local = local_files.get(&entry.path).unwrap();
        assert_eq!(local.len() as u64, entry.size);
        assert_eq!(blake3::hash(local).as_bytes(), &entry.hash);
        if corrupt_path.is_none() {
            corrupt_path = Some(entry.path);
        }
        verified += 1;
    }
    assert_eq!(verified, local_files.len());

    // 6. Simulate local corruption of 1 file -> invalidate ONLY that path -> plan re-downloads ONLY it.
    let bad_path = corrupt_path.unwrap();
    let repair_session: SessionStarted = json(
        d.call(
            "POST",
            &format!("{PREFIX}/sessions"),
            &token,
            Some(
                serde_json::to_vec(&EmbeddedSessionStart {
                    marker: Some(Marker {
                        device: device_id,
                        epoch,
                    }),
                    reconcile_mode: ReconcileMode::Fast,
                    ..start_req
                })
                .unwrap(),
            ),
            &[],
        )
        .await,
    )
    .await;
    assert!(!repair_session.reconcile);

    let missing_path = local_files
        .keys()
        .find(|p| *p != &bad_path)
        .unwrap()
        .clone();
    let inv: InvalidateReply = json(
        d.call(
            "POST",
            &format!("{PREFIX}/sessions/{}/invalidate", repair_session.session),
            &token,
            Some(
                serde_json::to_vec(&InvalidateRequest {
                    paths: vec![
                        (bad_path.clone(), Some(local_files[&bad_path].len() as u64)),
                        (missing_path.clone(), None),
                    ],
                })
                .unwrap(),
            ),
            &[],
        )
        .await,
    )
    .await;
    assert_eq!(inv.invalidated, 2);

    let (repair_page, repair_ops) = fetch_full_plan(&d, &repair_session.session, &token).await;
    assert_eq!(repair_page.header.totals.put, 2);
    assert_eq!(repair_ops.len(), 2);
    assert!(repair_ops.iter().any(|op| matches!(
        op,
        Op::Put { path, replace: true, .. } if path == &bad_path
    )));
    assert!(repair_ops.iter().any(|op| matches!(
        op,
        Op::Put { path, replace: false, .. } if path == &missing_path
    )));
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn fast_reconcile_adopts_and_moves_and_disambiguates_same_size_collisions() {
    let d = Daemon::new();
    // Add two distinct tracks of the exact same size to force a size collision.
    let same_a = d.library.join("Artist C/Same Size/01 - Alpha.flac");
    let same_b = d.library.join("Artist C/Same Size/02 - Beta.flac");
    write_track(&same_a, &tags("Alpha", "C", "Same Size", 1), 40_000);
    write_track(&same_b, &tags("Beta ", "C", "Same Size", 2), 40_000);
    // Pad whichever is shorter isn't needed if tags are equal byte length:
    // "Alpha" (5) vs "Beta " (5) produces identical FLAC size with different bytes!
    assert_eq!(
        std::fs::metadata(&same_a).unwrap().len(),
        std::fs::metadata(&same_b).unwrap().len()
    );
    d.rescan();

    let (_, token) = d.device(Scope::Sync);
    let files = d.files();
    let started: SessionStarted = json(
        d.call(
            "POST",
            &format!("{PREFIX}/sessions"),
            &token,
            Some(
                serde_json::to_vec(&EmbeddedSessionStart {
                    capabilities: Capabilities {
                        case_insensitive: true,
                        ..Default::default()
                    },
                    reconcile_mode: ReconcileMode::Fast,
                    ..Default::default()
                })
                .unwrap(),
            ),
            &[],
        )
        .await,
    )
    .await;
    assert!(started.reconcile);

    // Listing:
    // 0: exact path+size match (adopted with 0 reads)
    // 1: renamed unique-size file with no previous inventory entry (hashed)
    // 2: renamed colliding-size file (disambiguated via NeedHashes)
    let exact_path = "Artist A/Album One/01 - One.flac";
    let moved_unique_src = "Artist A/Album One/02 - Two.flac";
    let colliding_src = "Artist C/Same Size/01 - Alpha.flac";
    let mut listing = Vec::new();
    write_listed(&mut listing, exact_path, files[exact_path].len() as u64).unwrap();
    write_listed(
        &mut listing,
        "Old/MovedUnique.flac",
        files[moved_unique_src].len() as u64,
    )
    .unwrap();
    write_listed(
        &mut listing,
        "Old/Colliding.flac",
        files[colliding_src].len() as u64,
    )
    .unwrap();

    let (code, raw) = post_bin(
        &d,
        &format!("{PREFIX}/sessions/{}/reconcile?last=1", started.session),
        &token,
        listing,
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    let reply = read_reconcile_reply(&mut Cursor::new(&raw)).unwrap();
    assert_eq!(reply, ReconcileReply::NeedHashes(vec![1, 2]));

    let mut hash_chunk = Vec::new();
    write_reconcile_hash(
        &mut hash_chunk,
        &ReconcileHashEntry {
            index: 1,
            full_hash: true,
            digest: *blake3::hash(&files[moved_unique_src]).as_bytes(),
        },
    )
    .unwrap();
    write_reconcile_hash(
        &mut hash_chunk,
        &ReconcileHashEntry {
            index: 2,
            full_hash: true,
            digest: *blake3::hash(&files[colliding_src]).as_bytes(),
        },
    )
    .unwrap();
    let (code, raw) = post_bin(
        &d,
        &format!(
            "{PREFIX}/sessions/{}/reconcile/hashes?last=1",
            started.session
        ),
        &token,
        hash_chunk,
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    let ReconcileReply::Done(done) = read_reconcile_reply(&mut Cursor::new(&raw)).unwrap() else {
        panic!("expected Done after submitting collision hash");
    };
    assert_eq!(done.adopted, 1);
    assert_eq!(done.moves, 2);
    assert_eq!(done.other.files, 0);
    let (_, ops) = fetch_full_plan(&d, &started.session, &token).await;
    assert!(ops.iter().any(|op| matches!(
        op,
        Op::Move { from, path, .. } if from == "Old/Colliding.flac" && path == colliding_src
    )));
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn full_hash_reconcile_catches_silent_same_size_corruption_and_pull_handles_resume_and_gone()
{
    let d = Daemon::new();
    let (_, token) = d.device(Scope::Sync);
    let files = d.files();
    let p1 = "Artist A/Album One/01 - One.flac";
    let p2 = "Artist A/Album One/02 - Two.flac";

    // FullHash reconcile: p1 healthy, p2 same size but bad hash.
    let started: SessionStarted = json(
        d.call(
            "POST",
            &format!("{PREFIX}/sessions"),
            &token,
            Some(
                serde_json::to_vec(&EmbeddedSessionStart {
                    reconcile_mode: ReconcileMode::FullHash,
                    ..Default::default()
                })
                .unwrap(),
            ),
            &[],
        )
        .await,
    )
    .await;
    let mut listing = Vec::new();
    write_listed(&mut listing, p1, files[p1].len() as u64).unwrap();
    write_listed(&mut listing, p2, files[p2].len() as u64).unwrap();
    let (code, raw) = post_bin(
        &d,
        &format!("{PREFIX}/sessions/{}/reconcile?last=1", started.session),
        &token,
        listing,
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(
        read_reconcile_reply(&mut Cursor::new(&raw)).unwrap(),
        ReconcileReply::NeedHashes(vec![0, 1])
    );

    let mut hashes = Vec::new();
    write_reconcile_hash(
        &mut hashes,
        &ReconcileHashEntry {
            index: 0,
            full_hash: true,
            digest: *blake3::hash(&files[p1]).as_bytes(),
        },
    )
    .unwrap();
    // Flipped digest for p2 simulates silent on-card bit-rot with unchanged file size.
    let mut bad_digest = *blake3::hash(&files[p2]).as_bytes();
    bad_digest[0] ^= 0xFF;
    write_reconcile_hash(
        &mut hashes,
        &ReconcileHashEntry {
            index: 1,
            full_hash: true,
            digest: bad_digest,
        },
    )
    .unwrap();
    let (code, raw) = post_bin(
        &d,
        &format!(
            "{PREFIX}/sessions/{}/reconcile/hashes?last=1",
            started.session
        ),
        &token,
        hashes,
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    let ReconcileReply::Done(done) = read_reconcile_reply(&mut Cursor::new(&raw)).unwrap() else {
        panic!("expected Done");
    };
    assert_eq!(done.adopted, 1);
    assert_eq!(done.other.files, 1);

    // Fetch plan, then mutate p2 on disk BEFORE pull to verify Gone doesn't break the batch,
    // and verify valid offset resume + out-of-range ResetOffset in the same batch!
    let (_, ops) = fetch_full_plan(&d, &started.session, &token).await;
    let p2_put = ops.iter().find(|op| op.path() == p2).unwrap();
    let p3_put = ops
        .iter()
        .find(|op| op.path() == "Artist B/Album Two/01 - Three.flac")
        .unwrap();
    let (Op::Put { hash: h2, .. }, Op::Put { hash: h3, .. }) = (p2_put, p3_put) else {
        panic!("expected Put ops");
    };
    let p3_bytes = &files["Artist B/Album Two/01 - Three.flac"];
    // Mutate p2 on disk so its old hash becomes Gone mid-batch.
    retag(&d, "Two", "ChangedMidBatch");

    let items = vec![
        PullRequestItem {
            hash: decode_hex_hash(h2).unwrap(),
            offset: 0,
        },
        PullRequestItem {
            hash: decode_hex_hash(h3).unwrap(),
            offset: 1234,
        },
        PullRequestItem {
            hash: decode_hex_hash(h3).unwrap(),
            offset: (p3_bytes.len() as u64) + 999,
        },
    ];
    let mut pull_req = Vec::new();
    write_pull_request(&mut pull_req, &items).unwrap();
    let (code, raw) = post_bin(
        &d,
        &format!("{PREFIX}/sessions/{}/pull", started.session),
        &token,
        pull_req,
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    let parts = parse_pull_response(&raw);
    assert_eq!(parts.len(), 3);
    assert_eq!(parts[0].0, PULL_STATUS_GONE);
    assert!(parts[0].1.is_empty());
    assert_eq!(parts[1].0, PULL_STATUS_OK);
    assert_eq!(parts[1].1, &p3_bytes[1234..]);
    assert_eq!(parts[2].0, PULL_STATUS_RESET_OFFSET);
    assert_eq!(parts[2].1, p3_bytes.as_slice());
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn fast_reconcile_does_not_claim_unrelated_same_size_files_and_catches_known_same_size_edits()
{
    let d = Daemon::new();
    let (device_id, token) = d.device(Scope::Sync);
    super::tests::covers_made(&d, &token).await;
    let files = d.files();
    let target_path = "Artist A/Album One/01 - One.flac";
    let target_bytes = &files[target_path];

    // 1. Device has the real track AND an unrelated file of the exact same byte size.
    let started: SessionStarted = json(
        d.call(
            "POST",
            &format!("{PREFIX}/sessions"),
            &token,
            Some(
                serde_json::to_vec(&EmbeddedSessionStart {
                    reconcile_mode: ReconcileMode::Fast,
                    ..Default::default()
                })
                .unwrap(),
            ),
            &[],
        )
        .await,
    )
    .await;
    let mut listing = Vec::new();
    write_listed(&mut listing, target_path, target_bytes.len() as u64).unwrap();
    write_listed(
        &mut listing,
        "UserNotes/unrelated.bin",
        target_bytes.len() as u64,
    )
    .unwrap();

    let (code, raw) = post_bin(
        &d,
        &format!("{PREFIX}/sessions/{}/reconcile?last=1", started.session),
        &token,
        listing,
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    // Index 1 (unrelated file sharing target_path's size) MUST be disambiguated via hash, not claimed!
    assert_eq!(
        read_reconcile_reply(&mut Cursor::new(&raw)).unwrap(),
        ReconcileReply::NeedHashes(vec![1])
    );
    let mut hash_chunk = Vec::new();
    write_reconcile_hash(
        &mut hash_chunk,
        &ReconcileHashEntry {
            index: 1,
            full_hash: true,
            digest: *blake3::hash(b"completely unrelated content").as_bytes(),
        },
    )
    .unwrap();
    let (code, raw) = post_bin(
        &d,
        &format!(
            "{PREFIX}/sessions/{}/reconcile/hashes?last=1",
            started.session
        ),
        &token,
        hash_chunk,
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    let ReconcileReply::Done(done) = read_reconcile_reply(&mut Cursor::new(&raw)).unwrap() else {
        panic!("expected Done");
    };
    assert_eq!(done.adopted, 1);
    assert_eq!(done.other.files, 1);

    // 2. Retag track 1 in the Library to the EXACT SAME byte size (same-length tag value)
    // and run a known Fast reconcile (check=true). Server must request a digest instead of
    // silently treating the stale device copy as up to date!
    let mut same_size_tags = tags("One", "A", "Album One", 1);
    same_size_tags[0] = "TITLE=Onx".into();
    let full_target = d.library.join(target_path);
    write_track(&full_target, &same_size_tags, 50_000);
    assert_eq!(
        std::fs::metadata(&full_target).unwrap().len(),
        target_bytes.len() as u64
    );
    d.rescan();

    let started2: SessionStarted = json(
        d.call(
            "POST",
            &format!("{PREFIX}/sessions"),
            &token,
            Some(
                serde_json::to_vec(&EmbeddedSessionStart {
                    marker: Some(Marker {
                        device: device_id,
                        epoch: done.epoch,
                    }),
                    check: true,
                    reconcile_mode: ReconcileMode::Fast,
                    ..Default::default()
                })
                .unwrap(),
            ),
            &[],
        )
        .await,
    )
    .await;
    assert!(started2.reconcile);
    let mut listing2 = Vec::new();
    write_listed(&mut listing2, target_path, target_bytes.len() as u64).unwrap();
    let (code, raw) = post_bin(
        &d,
        &format!("{PREFIX}/sessions/{}/reconcile?last=1", started2.session),
        &token,
        listing2,
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(
        read_reconcile_reply(&mut Cursor::new(&raw)).unwrap(),
        ReconcileReply::NeedHashes(vec![0])
    );
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn sample_reconcile_mode_matches_by_listing_index() {
    let d = Daemon::new();
    let same_a = d.library.join("Artist C/Same/01 - Alpha.flac");
    let same_b = d.library.join("Artist C/Same/02 - Beta.flac");
    write_track(&same_a, &tags("Alpha", "C", "Same", 1), 40_000);
    write_track(&same_b, &tags("Beta ", "C", "Same", 2), 40_000);
    d.rescan();

    let (_, token) = d.device(Scope::Sync);
    let files = d.files();
    let path_a = "Artist C/Same/01 - Alpha.flac";
    let path_b = "Artist C/Same/02 - Beta.flac";

    let started: SessionStarted = json(
        d.call(
            "POST",
            &format!("{PREFIX}/sessions"),
            &token,
            Some(
                serde_json::to_vec(&EmbeddedSessionStart {
                    reconcile_mode: ReconcileMode::Sample,
                    ..Default::default()
                })
                .unwrap(),
            ),
            &[],
        )
        .await,
    )
    .await;

    let mut listing = Vec::new();
    write_listed(&mut listing, path_a, files[path_a].len() as u64).unwrap();
    write_listed(
        &mut listing,
        "Old/BetaCopy.flac",
        files[path_b].len() as u64,
    )
    .unwrap();
    let (code, raw) = post_bin(
        &d,
        &format!("{PREFIX}/sessions/{}/reconcile?last=1", started.session),
        &token,
        listing,
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    let ReconcileReply::NeedSamples(reqs) = read_reconcile_reply(&mut Cursor::new(&raw)).unwrap()
    else {
        panic!("expected NeedSamples");
    };
    assert_eq!(reqs.len(), 2);

    let mut sampled = Vec::new();
    for (idx, ranges) in reqs {
        let bytes = if idx == 0 {
            &files[path_a]
        } else {
            &files[path_b]
        };
        let hex = coversync_protocol::sample(
            &mut Cursor::new(bytes.as_slice()),
            bytes.len() as u64,
            &ranges,
        )
        .unwrap();
        write_reconcile_hash(
            &mut sampled,
            &ReconcileHashEntry {
                index: idx,
                full_hash: false,
                digest: decode_hex_hash(&hex).unwrap(),
            },
        )
        .unwrap();
    }
    let (code, raw) = post_bin(
        &d,
        &format!(
            "{PREFIX}/sessions/{}/reconcile/hashes?last=1",
            started.session
        ),
        &token,
        sampled,
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    let ReconcileReply::Done(done) = read_reconcile_reply(&mut Cursor::new(&raw)).unwrap() else {
        panic!("expected Done");
    };
    assert_eq!(done.adopted, 1);
    assert_eq!(done.moves, 1);
    let (_, ops) = fetch_full_plan(&d, &started.session, &token).await;
    assert!(ops.iter().any(|op| matches!(
        op,
        Op::Move { from, path, .. } if from == "Old/BetaCopy.flac" && path == path_b
    )));
}

// Bugs caught: 0, False positives: 0
#[test]
fn move_heavy_plan_pagination_stays_within_byte_budget() {
    use coversync_protocol::embedded::{PLAN_PAGE_BYTES, PLAN_PAGE_OPS, write_plan_page};
    use coversync_protocol::{PlanHeader, Totals};

    let mut ops = Vec::new();
    for i in 0..3_000usize {
        ops.push(Op::Move {
            from: format!("Old Very Long Artist Folder Name/Old Album Title {i:04}/01 - Long Track Name Number {i:04}.flac"),
            path: format!("New Very Long Artist Folder Name/New Album Title {i:04}/01 - Long Track Name Number {i:04}.flac"),
            size: 12_345_678,
            hash: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".into(),
        });
    }
    let header = PlanHeader {
        target: "v1".into(),
        totals: Totals {
            moves: ops.len() as u64,
            ..Default::default()
        },
    };
    let mut cursor = 0usize;
    let mut pages = 0usize;
    let mut delivered = Vec::new();
    while cursor < ops.len() {
        let (end, _) =
            super::embedded::plan_page_bounds(&ops, cursor, PLAN_PAGE_OPS, PLAN_PAGE_BYTES);
        assert!(end > cursor);
        let next = (end < ops.len()).then_some(end as u64);
        let mut buf = Vec::new();
        write_plan_page(&mut buf, &header, &ops[cursor..end], next).unwrap();
        assert!(
            buf.len() <= PLAN_PAGE_BYTES,
            "page {pages} encoded to {} bytes (> {PLAN_PAGE_BYTES})",
            buf.len()
        );
        let decoded = read_plan_page(&mut Cursor::new(&buf)).unwrap();
        delivered.extend(decoded.ops);
        pages += 1;
        cursor = end;
    }
    assert!(pages >= 2, "expected multiple pages, got {pages}");
    assert_eq!(delivered.len(), ops.len());
    assert_eq!(delivered[0].path(), ops[0].path());
    assert_eq!(delivered.last().unwrap().path(), ops.last().unwrap().path());
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn server_check_requested_upgrades_fast_reconcile_to_full_hash() {
    let d = Daemon::new();
    let (device_id, token) = d.device(Scope::Sync);
    super::tests::covers_made(&d, &token).await;
    let files = d.files();
    let track = "Artist A/Album One/01 - One.flac";
    let size = files[track].len() as u64;

    // Complete initial reconcile + sync of `track`.
    let started: SessionStarted = json(
        d.call(
            "POST",
            &format!("{PREFIX}/sessions"),
            &token,
            Some(
                serde_json::to_vec(&EmbeddedSessionStart {
                    client: Client::default(),
                    capabilities: Capabilities::default(),
                    marker: None,
                    check: false,
                    reconcile_mode: ReconcileMode::Fast,
                    free_bytes: None,
                    reason: Reason::User,
                })
                .unwrap(),
            ),
            &[(header::CONTENT_TYPE, "application/json")],
        )
        .await,
    )
    .await;
    let mut listing = Vec::new();
    write_listed(&mut listing, track, size).unwrap();
    let (code, raw) = post_bin(
        &d,
        &format!("{PREFIX}/sessions/{}/reconcile?last=1", started.session),
        &token,
        listing.clone(),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    let ReconcileReply::Done(done) = read_reconcile_reply(&mut Cursor::new(&raw)).unwrap() else {
        panic!("expected Done on initial exact path+size match");
    };

    // Owner clicks "Check files" in Sync setup.
    d.state
        .sync
        .store
        .set_flag(device_id, super::store::Flag::Check, true)
        .unwrap();

    // Next embedded session uses default ReconcileMode::Fast, but server upgrades it to FullHash!
    let started2: SessionStarted = json(
        d.call(
            "POST",
            &format!("{PREFIX}/sessions"),
            &token,
            Some(
                serde_json::to_vec(&EmbeddedSessionStart {
                    client: Client::default(),
                    capabilities: Capabilities::default(),
                    marker: Some(Marker {
                        device: device_id,
                        epoch: done.epoch,
                    }),
                    check: false,
                    reconcile_mode: ReconcileMode::Fast,
                    free_bytes: None,
                    reason: Reason::User,
                })
                .unwrap(),
            ),
            &[(header::CONTENT_TYPE, "application/json")],
        )
        .await,
    )
    .await;
    assert!(started2.reconcile);
    let (code, raw) = post_bin(
        &d,
        &format!("{PREFIX}/sessions/{}/reconcile?last=1", started2.session),
        &token,
        listing,
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(
        read_reconcile_reply(&mut Cursor::new(&raw)).unwrap(),
        ReconcileReply::NeedHashes(vec![0])
    );
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn multi_chunk_reconcile_duplicate_rejection_and_large_multichunk_pull() {
    let d = Daemon::new();
    let (device_id, token) = d.device(Scope::Sync);

    // Add a >512 KiB track (exceeds PULL_READ_CHUNK) + a second track so pull
    // exercises multiple `PullState::Streaming` reads followed by a second item.
    let big_rel = "Artist Big/Big Album/01 - Large.flac";
    let small_rel = "Artist Big/Big Album/02 - Small.flac";
    let big_path = d.library.join(big_rel);
    let small_path = d.library.join(small_rel);
    write_track(
        &big_path,
        &tags("Large", "Artist Big", "Big Album", 1),
        640 * 1024,
    );
    write_track(
        &small_path,
        &tags("Small", "Artist Big", "Big Album", 2),
        4 * 1024,
    );
    d.rescan();
    super::tests::covers_made(&d, &token).await;

    let files = d.files();
    assert!(
        files[big_rel].len() > 512 * 1024,
        "large track must exceed PULL_READ_CHUNK (512 KiB)"
    );

    // 1. Multi-chunk listing + multi-chunk hash submission in FullHash mode.
    let started: SessionStarted = json(
        d.call(
            "POST",
            &format!("{PREFIX}/sessions"),
            &token,
            Some(
                serde_json::to_vec(&EmbeddedSessionStart {
                    client: Client::default(),
                    capabilities: Capabilities::default(),
                    marker: None,
                    check: true,
                    reconcile_mode: ReconcileMode::FullHash,
                    free_bytes: None,
                    reason: Reason::User,
                })
                .unwrap(),
            ),
            &[(header::CONTENT_TYPE, "application/json")],
        )
        .await,
    )
    .await;
    let mut chunk1 = Vec::new();
    write_listed(&mut chunk1, big_rel, files[big_rel].len() as u64).unwrap();
    let (code, body1) = post_bin(
        &d,
        &format!("{PREFIX}/sessions/{}/reconcile", started.session),
        &token,
        chunk1,
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    assert!(body1.is_empty());

    let mut chunk2 = Vec::new();
    write_listed(&mut chunk2, small_rel, files[small_rel].len() as u64).unwrap();
    let (code, raw) = post_bin(
        &d,
        &format!("{PREFIX}/sessions/{}/reconcile?last=1", started.session),
        &token,
        chunk2,
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(
        read_reconcile_reply(&mut Cursor::new(&raw)).unwrap(),
        ReconcileReply::NeedHashes(vec![0, 1])
    );

    // Submit hashes across two separate chunks.
    let mut h1 = Vec::new();
    write_reconcile_hash(
        &mut h1,
        &ReconcileHashEntry {
            index: 0,
            full_hash: true,
            digest: *blake3::hash(&files[big_rel]).as_bytes(),
        },
    )
    .unwrap();
    let (code, hb1) = post_bin(
        &d,
        &format!("{PREFIX}/sessions/{}/reconcile/hashes", started.session),
        &token,
        h1,
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    assert!(hb1.is_empty());

    let mut h2 = Vec::new();
    write_reconcile_hash(
        &mut h2,
        &ReconcileHashEntry {
            index: 1,
            full_hash: true,
            digest: *blake3::hash(&files[small_rel]).as_bytes(),
        },
    )
    .unwrap();
    let (code, hraw) = post_bin(
        &d,
        &format!(
            "{PREFIX}/sessions/{}/reconcile/hashes?last=1",
            started.session
        ),
        &token,
        h2,
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    let ReconcileReply::Done(done) = read_reconcile_reply(&mut Cursor::new(&hraw)).unwrap() else {
        panic!("expected Done after multi-chunk hash submission");
    };
    assert_eq!(done.adopted, 2);

    // 2. Duplicate path in listing must be rejected with 400 Bad Request.
    let started_dup: SessionStarted = json(
        d.call(
            "POST",
            &format!("{PREFIX}/sessions"),
            &token,
            Some(
                serde_json::to_vec(&EmbeddedSessionStart {
                    client: Client::default(),
                    capabilities: Capabilities::default(),
                    marker: None,
                    check: true,
                    reconcile_mode: ReconcileMode::Fast,
                    free_bytes: None,
                    reason: Reason::User,
                })
                .unwrap(),
            ),
            &[(header::CONTENT_TYPE, "application/json")],
        )
        .await,
    )
    .await;
    let mut dup_chunk = Vec::new();
    write_listed(&mut dup_chunk, small_rel, files[small_rel].len() as u64).unwrap();
    let (code, _) = post_bin(
        &d,
        &format!("{PREFIX}/sessions/{}/reconcile", started_dup.session),
        &token,
        dup_chunk.clone(),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    let (code, _) = post_bin(
        &d,
        &format!("{PREFIX}/sessions/{}/reconcile?last=1", started_dup.session),
        &token,
        dup_chunk,
    )
    .await;
    assert_eq!(code, StatusCode::BAD_REQUEST);

    // 3. Stale/missing marker on an already-known device upgrades Fast to FullHash.
    let started_stale: SessionStarted = json(
        d.call(
            "POST",
            &format!("{PREFIX}/sessions"),
            &token,
            Some(
                serde_json::to_vec(&EmbeddedSessionStart {
                    client: Client::default(),
                    capabilities: Capabilities::default(),
                    marker: Some(Marker {
                        device: device_id,
                        epoch: "stale_epoch".into(),
                    }),
                    check: false,
                    reconcile_mode: ReconcileMode::Fast,
                    free_bytes: None,
                    reason: Reason::User,
                })
                .unwrap(),
            ),
            &[(header::CONTENT_TYPE, "application/json")],
        )
        .await,
    )
    .await;
    let mut stale_list = Vec::new();
    write_listed(&mut stale_list, small_rel, files[small_rel].len() as u64).unwrap();
    let (code, raw) = post_bin(
        &d,
        &format!(
            "{PREFIX}/sessions/{}/reconcile?last=1",
            started_stale.session
        ),
        &token,
        stale_list,
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(
        read_reconcile_reply(&mut Cursor::new(&raw)).unwrap(),
        ReconcileReply::NeedHashes(vec![0])
    );

    // 4. Multi-chunk Streaming pull: >512 KiB file followed by second file in one batch.
    let mut pull_req = Vec::new();
    write_pull_request(
        &mut pull_req,
        &[
            PullRequestItem {
                hash: *blake3::hash(&files[big_rel]).as_bytes(),
                offset: 0,
            },
            PullRequestItem {
                hash: *blake3::hash(&files[small_rel]).as_bytes(),
                offset: 0,
            },
        ],
    )
    .unwrap();
    let (code, pull_raw) = post_bin(
        &d,
        &format!("{PREFIX}/sessions/{}/pull", started_stale.session),
        &token,
        pull_req,
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    let items = parse_pull_response(&pull_raw);
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].0, PULL_STATUS_OK);
    assert_eq!(items[0].1, files[big_rel]);
    assert_eq!(items[1].0, PULL_STATUS_OK);
    assert_eq!(items[1].1, files[small_rel]);
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn verify_stream_paginates_across_multiple_inventory_pages() {
    let d = Daemon::new();
    let (device_id, token) = d.device(Scope::Sync);

    let total_rows = 2_100u64;
    let hash_hex = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let expected_raw_hash = decode_hex_hash(hash_hex).unwrap();
    let facts: Vec<Fact> = (0..total_rows)
        .map(|i| Fact::Put {
            path: format!("Artist/Album/{i:04}.flac"),
            hash: hash_hex.into(),
            size: 1000 + i,
        })
        .collect();
    d.state
        .sync
        .store
        .apply_facts(device_id, &facts, &[], |_, _| None, 0)
        .unwrap();

    let (code, raw) = body_bytes(
        d.call("GET", &format!("{PREFIX}/verify"), &token, None, &[])
            .await,
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    let mut cur = Cursor::new(&raw);
    let hdr = read_verify_header(&mut cur).unwrap();
    assert_eq!(hdr.total_files, total_rows);
    let expected_bytes: u64 = (0..total_rows).map(|i| 1000 + i).sum();
    assert_eq!(hdr.total_bytes, expected_bytes);

    let mut count = 0u64;
    while let Some(entry) = read_verify_entry(&mut cur).unwrap() {
        assert_eq!(entry.path, format!("Artist/Album/{count:04}.flac"));
        assert_eq!(entry.size, 1000 + count);
        assert_eq!(entry.hash, expected_raw_hash);
        count += 1;
    }
    assert_eq!(count, total_rows);
    assert_eq!(cur.position() as usize, raw.len());
}
