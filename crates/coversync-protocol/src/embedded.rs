//! Binary streaming sync protocol for constrained embedded players
//! (`/api/sync/embedded_v1/`).
//!
//! Kept separate from `/api/sync/v1/` (used by desktop and Android) so
//! embedded DAPs can optimize for low RAM (O(1) streaming), weak CPUs (zero
//! hot-path JSON, raw 32-byte BLAKE3 hashes, zero per-file HTTP round-trips),
//! and sequential microSD/exFAT writes while sharing the server's inventory,
//! target builder, planner, and Sync setup UI.
//!
//! For binary frames (`reconcile`, `reconcile/hashes`, `plan`, `pull`, and
//! `verify`), all integers are little-endian, all strings are UTF-8 preceded
//! by a `u16` byte length, and all content hashes are raw 32-byte BLAKE3
//! digests. Control endpoints (`sessions`, `facts`, `invalidate`, and `end`)
//! use JSON, including hexadecimal hashes in facts.

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};

use crate::{Capabilities, Client, Count, Marker, Op, PlanHeader, Reason, ReconcileDone, Totals};

/// Route prefix for the embedded binary sync protocol.
pub const PREFIX: &str = "/api/sync/embedded_v1";

/// Version token advertised in `GET /api/hello`'s `sync` array.
pub const HELLO_VERSION: &str = "embedded_v1";

/// Binary frame magic bytes.
pub const PLAN_MAGIC: &[u8; 4] = b"CSE1";
pub const PULL_REQ_MAGIC: &[u8; 4] = b"CSP1";
pub const PULL_RES_MAGIC: &[u8; 4] = b"CSR1";
pub const VERIFY_MAGIC: &[u8; 4] = b"CSV1";

/// Maximum operations returned on one binary plan page.
pub const PLAN_PAGE_OPS: usize = 4096;

/// Target byte cap per binary plan page.
pub const PLAN_PAGE_BYTES: usize = 512 * 1024;

/// Maximum items accepted in a single `/pull` request.
pub const MAX_PULL_ITEMS: usize = 4096;

/// Plan cursor sentinel indicating there are no further pages.
pub const NO_NEXT_CURSOR: u64 = u64::MAX;

/// Reconcile reply frame tags.
pub const RECONCILE_TAG_DONE: u8 = 0x00;
pub const RECONCILE_TAG_NEED_SAMPLES: u8 = 0x01;
pub const RECONCILE_TAG_NEED_HASHES: u8 = 0x02;

/// Reconcile hash-submission entry kind tags.
pub const HASH_KIND_SAMPLE: u8 = 0x00;
pub const HASH_KIND_FULL: u8 = 0x01;

/// Binary plan operation tags.
pub const OP_TAG_DELETE: u8 = 0x01;
pub const OP_TAG_MKDIR: u8 = 0x02;
pub const OP_TAG_MOVE: u8 = 0x03;
pub const OP_TAG_RMDIR: u8 = 0x04;
pub const OP_TAG_PUT: u8 = 0x05;

/// Pull response item status codes.
pub const PULL_STATUS_OK: u8 = 0x00;
pub const PULL_STATUS_GONE: u8 = 0x01;
pub const PULL_STATUS_RESET_OFFSET: u8 = 0x02;
pub const PULL_STATUS_END: u8 = 0xFF;

/// Raw 32-byte BLAKE3 digest.
pub type Hash32 = [u8; 32];

/// How the server reconciles an embedded device's folder listing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReconcileMode {
    /// Adopt exact `(path, size)` matches and known unique-size moves without
    /// reading file contents. Request hashes for unfamiliar or conflicting matches.
    #[default]
    Fast,
    /// Match files using byte-range tag/edge samples (same semantics as v1).
    Sample,
    /// Match files by full-file BLAKE3 hashes with zero server disk reads
    /// (server matches directly against its cached target hashes).
    FullHash,
}

/// `POST /api/sync/embedded_v1/sessions` request body.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EmbeddedSessionStart {
    pub client: Client,
    pub capabilities: Capabilities,
    pub marker: Option<Marker>,
    pub check: bool,
    pub reconcile_mode: ReconcileMode,
    pub free_bytes: Option<u64>,
    pub reason: Reason,
}

/// `POST /api/sync/embedded_v1/sessions/{s}/invalidate` request body.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvalidateRequest {
    /// Each damaged or missing path paired with its observed on-disk size,
    /// or `None` when the file is missing.
    pub paths: Vec<(String, Option<u64>)>,
}

/// `POST /api/sync/embedded_v1/sessions/{s}/invalidate` reply body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvalidateReply {
    pub invalidated: usize,
}

/// One file entry in a binary reconcile listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BinaryListed {
    pub path: String,
    pub size: u64,
}

/// Server reply to `POST /reconcile?last=1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReconcileReply {
    Done(ReconcileDone),
    NeedSamples(Vec<(u32, Vec<[u64; 2]>)>),
    NeedHashes(Vec<u32>),
}

/// One hash/sample submission entry for `POST /reconcile/hashes`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconcileHashEntry {
    pub index: u32,
    pub full_hash: bool,
    pub digest: Hash32,
}

/// Decoded binary plan page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BinaryPlanPage {
    pub header: PlanHeader,
    pub ops: Vec<Op>,
    pub next: Option<u64>,
}

/// One file requested in `POST /pull`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PullRequestItem {
    pub hash: Hash32,
    pub offset: u64,
}

/// Header of `GET /verify` binary inventory stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerifyHeader {
    pub total_files: u64,
    pub total_bytes: u64,
}

/// One file entry in `GET /verify` binary inventory stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyEntry {
    pub path: String,
    pub size: u64,
    pub hash: Hash32,
}

/// Decode 64 lowercase/uppercase ASCII hex characters into a 32-byte digest.
pub fn decode_hex_hash(hex: &str) -> io::Result<Hash32> {
    let bytes = hex.as_bytes();
    if bytes.len() != 64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("expected 64 hex chars, got {}", bytes.len()),
        ));
    }
    let nibble = |b: u8| -> io::Result<u8> {
        match b {
            b'0'..=b'9' => Ok(b - b'0'),
            b'a'..=b'f' => Ok(b - b'a' + 10),
            b'A'..=b'F' => Ok(b - b'A' + 10),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid hex digit in hash",
            )),
        }
    };
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        let hi = nibble(bytes[i * 2])?;
        let lo = nibble(bytes[i * 2 + 1])?;
        *slot = (hi << 4) | lo;
    }
    Ok(out)
}

/// Encode a 32-byte digest into 64 lowercase hex characters.
pub fn encode_hex_hash(hash: &Hash32) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for &b in hash {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn write_u8(w: &mut impl Write, v: u8) -> io::Result<()> {
    w.write_all(&[v])
}

fn write_u16(w: &mut impl Write, v: u16) -> io::Result<()> {
    w.write_all(&v.to_le_bytes())
}

fn write_u32(w: &mut impl Write, v: u32) -> io::Result<()> {
    w.write_all(&v.to_le_bytes())
}

fn write_u64(w: &mut impl Write, v: u64) -> io::Result<()> {
    w.write_all(&v.to_le_bytes())
}

fn write_str(w: &mut impl Write, s: &str) -> io::Result<()> {
    let len = u16::try_from(s.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "string exceeds u16 length"))?;
    write_u16(w, len)?;
    w.write_all(s.as_bytes())
}

fn read_u8(r: &mut impl Read) -> io::Result<u8> {
    let mut b = [0u8; 1];
    r.read_exact(&mut b)?;
    Ok(b[0])
}

fn read_u16(r: &mut impl Read) -> io::Result<u16> {
    let mut b = [0u8; 2];
    r.read_exact(&mut b)?;
    Ok(u16::from_le_bytes(b))
}

fn read_u32(r: &mut impl Read) -> io::Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}

fn read_u64(r: &mut impl Read) -> io::Result<u64> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b)?;
    Ok(u64::from_le_bytes(b))
}

fn read_hash(r: &mut impl Read) -> io::Result<Hash32> {
    let mut h = [0u8; 32];
    r.read_exact(&mut h)?;
    Ok(h)
}

fn read_str(r: &mut impl Read) -> io::Result<String> {
    let len = usize::from(read_u16(r)?);
    read_str_with_len(r, len)
}

fn read_str_with_len(r: &mut impl Read, len: usize) -> io::Result<String> {
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    String::from_utf8(buf).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// Write one binary listing record (`[path_len: u16][path][size: u64]`).
pub fn write_listed(w: &mut impl Write, path: &str, size: u64) -> io::Result<()> {
    write_str(w, path)?;
    write_u64(w, size)
}

/// Decode all binary listing records from a slice.
pub fn read_listed_all(mut bytes: &[u8]) -> io::Result<Vec<BinaryListed>> {
    let mut out = Vec::new();
    while !bytes.is_empty() {
        let path = read_str(&mut bytes)?;
        let size = read_u64(&mut bytes)?;
        out.push(BinaryListed { path, size });
    }
    Ok(out)
}

/// Encode a `ReconcileReply` into binary bytes.
pub fn write_reconcile_reply(w: &mut impl Write, reply: &ReconcileReply) -> io::Result<()> {
    match reply {
        ReconcileReply::Done(done) => {
            write_u8(w, RECONCILE_TAG_DONE)?;
            write_str(w, &done.epoch)?;
            write_u64(w, done.adopted)?;
            write_u64(w, done.moves)?;
            write_u64(w, done.other.files)?;
            write_u64(w, done.other.bytes)
        }
        ReconcileReply::NeedSamples(items) => {
            write_u8(w, RECONCILE_TAG_NEED_SAMPLES)?;
            let count = u32::try_from(items.len()).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidInput, "too many sample requests")
            })?;
            write_u32(w, count)?;
            for (idx, ranges) in items {
                write_u32(w, *idx)?;
                let rcount = u16::try_from(ranges.len()).map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidInput, "too many sample ranges")
                })?;
                write_u16(w, rcount)?;
                for &[start, end] in ranges {
                    write_u64(w, start)?;
                    write_u64(w, end)?;
                }
            }
            Ok(())
        }
        ReconcileReply::NeedHashes(indices) => {
            write_u8(w, RECONCILE_TAG_NEED_HASHES)?;
            let count = u32::try_from(indices.len()).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidInput, "too many hash requests")
            })?;
            write_u32(w, count)?;
            for &idx in indices {
                write_u32(w, idx)?;
            }
            Ok(())
        }
    }
}

/// Decode a `ReconcileReply` from a reader.
pub fn read_reconcile_reply(r: &mut impl Read) -> io::Result<ReconcileReply> {
    let tag = read_u8(r)?;
    match tag {
        RECONCILE_TAG_DONE => {
            let epoch = read_str(r)?;
            let adopted = read_u64(r)?;
            let moves = read_u64(r)?;
            let files = read_u64(r)?;
            let bytes = read_u64(r)?;
            Ok(ReconcileReply::Done(ReconcileDone {
                epoch,
                adopted,
                moves,
                other: Count { files, bytes },
            }))
        }
        RECONCILE_TAG_NEED_SAMPLES => {
            let count = read_u32(r)? as usize;
            let mut items = Vec::with_capacity(count.min(4096));
            for _ in 0..count {
                let idx = read_u32(r)?;
                let rcount = usize::from(read_u16(r)?);
                let mut ranges = Vec::with_capacity(rcount.min(64));
                for _ in 0..rcount {
                    let start = read_u64(r)?;
                    let end = read_u64(r)?;
                    ranges.push([start, end]);
                }
                items.push((idx, ranges));
            }
            Ok(ReconcileReply::NeedSamples(items))
        }
        RECONCILE_TAG_NEED_HASHES => {
            let count = read_u32(r)? as usize;
            let mut indices = Vec::with_capacity(count.min(4096));
            for _ in 0..count {
                indices.push(read_u32(r)?);
            }
            Ok(ReconcileReply::NeedHashes(indices))
        }
        other => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unknown reconcile reply tag {other:#x}"),
        )),
    }
}

/// Write one hash/sample entry for `POST /reconcile/hashes`.
pub fn write_reconcile_hash(w: &mut impl Write, entry: &ReconcileHashEntry) -> io::Result<()> {
    write_u32(w, entry.index)?;
    write_u8(
        w,
        if entry.full_hash {
            HASH_KIND_FULL
        } else {
            HASH_KIND_SAMPLE
        },
    )?;
    w.write_all(&entry.digest)
}

/// Decode all hash/sample entries from a `POST /reconcile/hashes` chunk.
pub fn read_reconcile_hashes_all(mut bytes: &[u8]) -> io::Result<Vec<ReconcileHashEntry>> {
    const RECORD_LEN: usize = 4 + 1 + 32;
    if !bytes.len().is_multiple_of(RECORD_LEN) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "reconcile hash chunk is truncated",
        ));
    }
    let mut out = Vec::with_capacity(bytes.len() / RECORD_LEN);
    while !bytes.is_empty() {
        let index = read_u32(&mut bytes)?;
        let kind = read_u8(&mut bytes)?;
        let full_hash = match kind {
            HASH_KIND_SAMPLE => false,
            HASH_KIND_FULL => true,
            other => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unknown hash kind {other:#x}"),
                ));
            }
        };
        let digest = read_hash(&mut bytes)?;
        out.push(ReconcileHashEntry {
            index,
            full_hash,
            digest,
        });
    }
    Ok(out)
}

/// Encode a binary plan page (`GET /plan`).
pub fn write_plan_page(
    w: &mut impl Write,
    header: &PlanHeader,
    ops: &[Op],
    next: Option<u64>,
) -> io::Result<()> {
    w.write_all(PLAN_MAGIC)?;
    write_str(w, &header.target)?;
    let t = &header.totals;
    write_u64(w, t.delete)?;
    write_u64(w, t.moves)?;
    write_u64(w, t.rmdir)?;
    write_u64(w, t.mkdir)?;
    write_u64(w, t.put)?;
    write_u64(w, t.put_bytes)?;
    write_u64(w, t.preparing)?;
    write_u64(w, t.short_bytes)?;
    let count = u32::try_from(ops.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "too many ops in plan page"))?;
    write_u32(w, count)?;
    write_u64(w, next.unwrap_or(NO_NEXT_CURSOR))?;
    for op in ops {
        match op {
            Op::Delete { path, size, hash } => {
                write_u8(w, OP_TAG_DELETE)?;
                write_str(w, path)?;
                write_u64(w, *size)?;
                if let Some(h) = hash {
                    write_u8(w, 1)?;
                    w.write_all(&decode_hex_hash(h)?)?;
                } else {
                    write_u8(w, 0)?;
                }
            }
            Op::Mkdir { path } => {
                write_u8(w, OP_TAG_MKDIR)?;
                write_str(w, path)?;
            }
            Op::Move {
                from,
                path,
                size,
                hash,
            } => {
                write_u8(w, OP_TAG_MOVE)?;
                write_str(w, from)?;
                write_str(w, path)?;
                write_u64(w, *size)?;
                w.write_all(&decode_hex_hash(hash)?)?;
            }
            Op::Rmdir { path } => {
                write_u8(w, OP_TAG_RMDIR)?;
                write_str(w, path)?;
            }
            Op::Put {
                path,
                hash,
                size,
                replace,
                ..
            } => {
                write_u8(w, OP_TAG_PUT)?;
                write_str(w, path)?;
                w.write_all(&decode_hex_hash(hash)?)?;
                write_u64(w, *size)?;
                write_u8(w, u8::from(*replace))?;
            }
        }
    }
    Ok(())
}

/// Decode a binary plan page from a reader.
pub fn read_plan_page(r: &mut impl Read) -> io::Result<BinaryPlanPage> {
    let mut magic = [0u8; 4];
    r.read_exact(&mut magic)?;
    if &magic != PLAN_MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid binary plan magic",
        ));
    }
    let target = read_str(r)?;
    let totals = Totals {
        delete: read_u64(r)?,
        moves: read_u64(r)?,
        rmdir: read_u64(r)?,
        mkdir: read_u64(r)?,
        put: read_u64(r)?,
        put_bytes: read_u64(r)?,
        preparing: read_u64(r)?,
        short_bytes: read_u64(r)?,
    };
    let count = read_u32(r)? as usize;
    let next_raw = read_u64(r)?;
    let next = (next_raw != NO_NEXT_CURSOR).then_some(next_raw);
    let mut ops = Vec::with_capacity(count.min(PLAN_PAGE_OPS));
    for _ in 0..count {
        let tag = read_u8(r)?;
        let op = match tag {
            OP_TAG_DELETE => {
                let path = read_str(r)?;
                let size = read_u64(r)?;
                let has_hash = read_u8(r)?;
                let hash = match has_hash {
                    0 => None,
                    1 => Some(encode_hex_hash(&read_hash(r)?)),
                    other => {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("invalid delete hash flag {other:#x}"),
                        ));
                    }
                };
                Op::Delete { path, size, hash }
            }
            OP_TAG_MKDIR => Op::Mkdir { path: read_str(r)? },
            OP_TAG_MOVE => {
                let from = read_str(r)?;
                let path = read_str(r)?;
                let size = read_u64(r)?;
                let hash = encode_hex_hash(&read_hash(r)?);
                Op::Move {
                    from,
                    path,
                    size,
                    hash,
                }
            }
            OP_TAG_RMDIR => Op::Rmdir { path: read_str(r)? },
            OP_TAG_PUT => {
                let path = read_str(r)?;
                let hash = encode_hex_hash(&read_hash(r)?);
                let size = read_u64(r)?;
                let flags = read_u8(r)?;
                Op::Put {
                    path,
                    hash,
                    size,
                    track: None,
                    album: None,
                    replace: (flags & 1) != 0,
                }
            }
            other => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unknown binary plan op tag {other:#x}"),
                ));
            }
        };
        ops.push(op);
    }
    Ok(BinaryPlanPage {
        header: PlanHeader { target, totals },
        ops,
        next,
    })
}

/// Encode a `POST /pull` request body.
pub fn write_pull_request(w: &mut impl Write, items: &[PullRequestItem]) -> io::Result<()> {
    if items.len() > MAX_PULL_ITEMS {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "pull batch exceeds MAX_PULL_ITEMS",
        ));
    }
    w.write_all(PULL_REQ_MAGIC)?;
    write_u32(w, items.len() as u32)?;
    for item in items {
        w.write_all(&item.hash)?;
        write_u64(w, item.offset)?;
    }
    Ok(())
}

/// Decode a `POST /pull` request body.
pub fn read_pull_request(mut bytes: &[u8]) -> io::Result<Vec<PullRequestItem>> {
    let mut magic = [0u8; 4];
    bytes.read_exact(&mut magic)?;
    if &magic != PULL_REQ_MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid pull request magic",
        ));
    }
    let count = read_u32(&mut bytes)? as usize;
    if count > MAX_PULL_ITEMS {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "pull batch exceeds MAX_PULL_ITEMS",
        ));
    }
    let expected = count.saturating_mul(32 + 8);
    if bytes.len() != expected {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "pull request length mismatch",
        ));
    }
    let mut items = Vec::with_capacity(count);
    for _ in 0..count {
        let hash = read_hash(&mut bytes)?;
        let offset = read_u64(&mut bytes)?;
        items.push(PullRequestItem { hash, offset });
    }
    Ok(items)
}

/// Write `GET /verify` stream header.
pub fn write_verify_header(w: &mut impl Write, header: VerifyHeader) -> io::Result<()> {
    w.write_all(VERIFY_MAGIC)?;
    write_u64(w, header.total_files)?;
    write_u64(w, header.total_bytes)
}

/// Read `GET /verify` stream header.
pub fn read_verify_header(r: &mut impl Read) -> io::Result<VerifyHeader> {
    let mut magic = [0u8; 4];
    r.read_exact(&mut magic)?;
    if &magic != VERIFY_MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid verify stream magic",
        ));
    }
    let total_files = read_u64(r)?;
    let total_bytes = read_u64(r)?;
    Ok(VerifyHeader {
        total_files,
        total_bytes,
    })
}

/// Write one entry in `GET /verify` stream.
pub fn write_verify_entry(
    w: &mut impl Write,
    path: &str,
    size: u64,
    hash: &Hash32,
) -> io::Result<()> {
    if path.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "verify entry path cannot be empty",
        ));
    }
    write_str(w, path)?;
    write_u64(w, size)?;
    w.write_all(hash)
}

/// Write end-of-stream sentinel (`path_len = 0`) for `GET /verify`.
pub fn write_verify_end(w: &mut impl Write) -> io::Result<()> {
    write_u16(w, 0)
}

/// Read the next `VerifyEntry` from `GET /verify`, returning `Ok(None)` on the
/// explicit end sentinel (`path_len == 0`). Unexpected EOF returns `Err`.
pub fn read_verify_entry(r: &mut impl Read) -> io::Result<Option<VerifyEntry>> {
    let len = usize::from(read_u16(r)?);
    if len == 0 {
        return Ok(None);
    }
    let path = read_str_with_len(r, len)?;
    let size = read_u64(r)?;
    let hash = read_hash(r)?;
    Ok(Some(VerifyEntry { path, size, hash }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    // Bugs caught: 0, False positives: 0
    #[test]
    fn binary_plan_pull_reconcile_and_verify_roundtrip() {
        let h1 = "0123456789abcdef".repeat(4);
        let h2 = "fedcba9876543210".repeat(4);
        let h1_raw = decode_hex_hash(&h1).unwrap();
        let h2_raw = decode_hex_hash(&h2).unwrap();
        assert_eq!(encode_hex_hash(&h1_raw), h1);

        // Plan page roundtrip.
        let header = PlanHeader {
            target: "t_abc123".into(),
            totals: Totals {
                delete: 2,
                moves: 1,
                rmdir: 1,
                mkdir: 1,
                put: 1,
                put_bytes: 12345,
                preparing: 3,
                short_bytes: 0,
            },
        };
        let ops = vec![
            Op::Delete {
                path: "old/a.flac".into(),
                size: 100,
                hash: Some(h1.clone()),
            },
            Op::Delete {
                path: "other.txt".into(),
                size: 5,
                hash: None,
            },
            Op::Mkdir {
                path: "Artist/Album".into(),
            },
            Op::Move {
                from: "a.flac".into(),
                path: "Artist/Album/01.flac".into(),
                size: 999,
                hash: h2.clone(),
            },
            Op::Rmdir { path: "old".into() },
            Op::Put {
                path: "Artist/Album/cover.jpg".into(),
                hash: h1.clone(),
                size: 12345,
                track: None,
                album: None,
                replace: true,
            },
        ];
        let mut buf = Vec::new();
        write_plan_page(&mut buf, &header, &ops, Some(4096)).unwrap();
        let decoded = read_plan_page(&mut Cursor::new(&buf)).unwrap();
        assert_eq!(decoded.header, header);
        assert_eq!(decoded.ops, ops);
        assert_eq!(decoded.next, Some(4096));

        // Pull request roundtrip.
        let items = vec![
            PullRequestItem {
                hash: h1_raw,
                offset: 4096,
            },
            PullRequestItem {
                hash: h2_raw,
                offset: 0,
            },
        ];
        buf.clear();
        write_pull_request(&mut buf, &items).unwrap();
        assert_eq!(read_pull_request(&buf).unwrap(), items);

        // Reconcile replies roundtrip.
        for reply in [
            ReconcileReply::Done(ReconcileDone {
                epoch: "e_123".into(),
                adopted: 10,
                moves: 2,
                other: Count {
                    files: 1,
                    bytes: 42,
                },
            }),
            ReconcileReply::NeedSamples(vec![(7, vec![[0, 65536], [100_000, 165_536]])]),
            ReconcileReply::NeedHashes(vec![0, 5, 99]),
        ] {
            buf.clear();
            write_reconcile_reply(&mut buf, &reply).unwrap();
            assert_eq!(read_reconcile_reply(&mut Cursor::new(&buf)).unwrap(), reply);
        }

        // Reconcile hashes chunk roundtrip.
        buf.clear();
        let entry = ReconcileHashEntry {
            index: 42,
            full_hash: true,
            digest: h1_raw,
        };
        write_reconcile_hash(&mut buf, &entry).unwrap();
        assert_eq!(read_reconcile_hashes_all(&buf).unwrap(), vec![entry]);

        // Verify stream roundtrip + truncated stream rejection.
        buf.clear();
        write_verify_header(
            &mut buf,
            VerifyHeader {
                total_files: 1,
                total_bytes: 555,
            },
        )
        .unwrap();
        write_verify_entry(&mut buf, "A/1.flac", 555, &h1_raw).unwrap();
        // Truncated before end sentinel must fail instead of returning Ok(None).
        {
            let mut cur = Cursor::new(&buf);
            assert_eq!(
                read_verify_header(&mut cur).unwrap(),
                VerifyHeader {
                    total_files: 1,
                    total_bytes: 555
                }
            );
            assert_eq!(
                read_verify_entry(&mut cur).unwrap(),
                Some(VerifyEntry {
                    path: "A/1.flac".into(),
                    size: 555,
                    hash: h1_raw
                })
            );
            assert!(read_verify_entry(&mut cur).is_err());
        }
        write_verify_end(&mut buf).unwrap();
        let mut cur = Cursor::new(&buf);
        let _ = read_verify_header(&mut cur).unwrap();
        assert!(read_verify_entry(&mut cur).unwrap().is_some());
        assert_eq!(read_verify_entry(&mut cur).unwrap(), None);
    }
}
