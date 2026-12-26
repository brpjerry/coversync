//! A reconcile: the folder's listing, then samples of the files the server
//! picks, from which it rebuilds what it knows the device
//! holds. The only time a sync reads files already on the device.

use std::io::Read;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use bytes::Bytes;
use coversync_protocol::{Listed, ReconcileDone, SampleRequest, Sampled};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::http::Api;
use crate::storage::Storage;
use crate::{Error, Observer, Phase, blocking};

/// About how much listing or samples goes in one request.
const REQUEST_BYTES: usize = 4 << 20;
/// Files read at once.
const READERS: usize = 4;

pub(crate) async fn reconcile(
    api: &Api,
    session: &str,
    storage: &Arc<dyn Storage>,
    observer: &dyn Observer,
    cancel: &CancellationToken,
) -> Result<ReconcileDone, Error> {
    observer.phase(Phase::Listing);
    let s = storage.clone();
    let c = cancel.clone();
    let listing = blocking(move || {
        let mut lines = Vec::new();
        let mut files = 0u64;
        s.list(&|| c.is_cancelled(), &mut |l: Listed| {
            serde_json::to_writer(&mut lines, &l).expect("listings serialize");
            lines.push(b'\n');
            files += 1;
        })?;
        Ok::<_, std::io::Error>((lines, files))
    })
    .await?
    .map_err(|e| Error::Storage(format!("couldn't list sync folder: {e}")))?;
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    let (listing, files) = listing;
    tracing::info!(files, "listed the folder");

    let base = format!("{}/sessions/{session}", coversync_protocol::PREFIX);
    let wanted = send_lines(api, &format!("{base}/reconcile"), &listing, cancel).await?;
    let wanted: Vec<SampleRequest> = wanted
        .split(|&b| b == b'\n')
        .filter(|l| !l.trim_ascii().is_empty())
        .map(crate::http::parse)
        .collect::<Result<_, _>>()?;

    let read = Arc::new(AtomicU64::new(0));
    let gate = Arc::new(Semaphore::new(READERS));
    let mut tasks = JoinSet::new();
    for w in wanted {
        let (s, gate, read, c) = (storage.clone(), gate.clone(), read.clone(), cancel.clone());
        tasks.spawn(async move {
            let _permit = gate.acquire_owned().await.expect("never closed");
            blocking(move || sample(&*s, w, &read, &c)).await
        });
    }
    // Every reader runs to its end (quickly, once cancelled: each checks)
    // before the sync lets the folder go.
    let mut sampled = Vec::new();
    while let Some(done) = tasks.join_next().await {
        let done = done.map_err(|e| Error::Storage(e.to_string()))???;
        if let Some(line) = done {
            serde_json::to_writer(&mut sampled, &line).expect("samples serialize");
            sampled.push(b'\n');
        }
    }
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    tracing::info!(
        bytes_read = read.load(Ordering::Relaxed),
        "sampled the folder"
    );
    let done = send_lines(api, &format!("{base}/reconcile/samples"), &sampled, cancel).await?;
    crate::http::parse(&done)
}

/// One file's sample. A file that can't be read (gone meanwhile,
/// unreadable) is left out: the server counts it as one of the user's own.
fn sample(
    storage: &dyn Storage,
    w: SampleRequest,
    read: &AtomicU64,
    cancel: &CancellationToken,
) -> Result<Option<Sampled>, Error> {
    if cancel.is_cancelled() {
        return Ok(None);
    }
    let mut f = match storage.open(&w.path) {
        Ok(f) => f,
        Err(e) => {
            tracing::debug!(path = w.path, "couldn't open a file to sample: {e}");
            return Ok(None);
        }
    };
    let size = match f.seek(std::io::SeekFrom::End(0)) {
        Ok(n) => n,
        Err(e) => {
            tracing::debug!(path = w.path, "couldn't size a file to sample: {e}");
            return Ok(None);
        }
    };
    read.fetch_add(
        w.ranges.iter().map(|[a, b]| b.saturating_sub(*a)).sum(),
        Ordering::Relaxed,
    );
    // A large range (embedded art) on slow storage stops at a cancel.
    let mut f = Cancellable { inner: f, cancel };
    match coversync_protocol::sample(&mut f, size, &w.ranges) {
        Ok(sample) => Ok(Some(Sampled {
            path: w.path,
            sample: Some(sample),
            hash: None,
        })),
        Err(e) => {
            tracing::debug!(path = w.path, "couldn't sample a file: {e}");
            Ok(None)
        }
    }
}

/// A file read that fails once the sync is cancelled (not as Interrupted,
/// which `read_exact` would retry).
struct Cancellable<'a, R> {
    inner: R,
    cancel: &'a CancellationToken,
}

impl<R: Read> Read for Cancellable<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.cancel.is_cancelled() {
            return Err(std::io::Error::other("canceled"));
        }
        self.inner.read(buf)
    }
}

impl<R: std::io::Seek> std::io::Seek for Cancellable<'_, R> {
    fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
        self.inner.seek(pos)
    }
}

/// NDJSON sent in parts, the last with `?last=1` (sent even when there's
/// nothing): the last reply.
async fn send_lines(
    api: &Api,
    path: &str,
    lines: &[u8],
    cancel: &CancellationToken,
) -> Result<Bytes, Error> {
    let mut rest = lines;
    loop {
        let cut = if rest.len() <= REQUEST_BYTES {
            rest.len()
        } else {
            // At a line's end.
            rest[..REQUEST_BYTES]
                .iter()
                .rposition(|&b| b == b'\n')
                .map_or(rest.len(), |i| i + 1)
        };
        let (part, after) = rest.split_at(cut);
        let last = after.is_empty();
        let url = if last {
            format!("{path}?last=1")
        } else {
            path.to_string()
        };
        let reply = tokio::select! {
            r = api.post_lines(&url, Bytes::copy_from_slice(part)) => r?,
            _ = cancel.cancelled() => return Err(Error::Cancelled),
        };
        if last {
            return Ok(reply);
        }
        rest = after;
    }
}

use std::io::Seek as _;
