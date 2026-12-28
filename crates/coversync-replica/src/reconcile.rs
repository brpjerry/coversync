//! A reconcile: the folder's listing, then samples of the files the server
//! picks, from which it rebuilds what it knows the device
//! holds. The only time a sync reads files already on the device.

use std::io::{Seek as _, SeekFrom};
use std::sync::Arc;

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
    let wanted = send_lines(api, &format!("{base}/reconcile"), listing.into(), cancel).await?;
    let wanted: Vec<SampleRequest> = wanted
        .split(|&b| b == b'\n')
        .filter(|l| !l.trim_ascii().is_empty())
        .map(crate::http::parse)
        .collect::<Result<_, _>>()?;

    let files = wanted.len();
    let gate = Arc::new(Semaphore::new(READERS));
    let mut tasks = JoinSet::new();
    for w in wanted {
        let (s, gate, c) = (storage.clone(), gate.clone(), cancel.clone());
        tasks.spawn(async move {
            let _permit = gate.acquire_owned().await.expect("never closed");
            blocking(move || {
                if c.is_cancelled() {
                    return None;
                }
                // A file that can't be read (gone meanwhile) is left out: the
                // server counts it as one of the user's own.
                sample(&*s, &w)
                    .inspect_err(|e| tracing::debug!(path = w.path, "couldn't sample a file: {e}"))
                    .ok()
            })
            .await
        });
    }
    // Every reader runs to its end (quickly, once cancelled) before the sync
    // lets the folder go.
    let mut sampled = Vec::new();
    for line in tasks.join_all().await {
        if let Some(line) = line? {
            serde_json::to_writer(&mut sampled, &line).expect("samples serialize");
            sampled.push(b'\n');
        }
    }
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    tracing::info!(files, "sampled the folder");
    let url = format!("{base}/reconcile/samples");
    let done = send_lines(api, &url, sampled.into(), cancel).await?;
    crate::http::parse(&done)
}

fn sample(storage: &dyn Storage, w: &SampleRequest) -> std::io::Result<Sampled> {
    let mut f = storage.open(&w.path)?;
    let size = f.seek(SeekFrom::End(0))?;
    Ok(Sampled {
        path: w.path.clone(),
        sample: Some(coversync_protocol::sample(&mut f, size, &w.ranges)?),
        hash: None,
    })
}

/// NDJSON sent in parts, the last with `?last=1` (sent even when there's
/// nothing): the last reply.
async fn send_lines(
    api: &Api,
    path: &str,
    mut lines: Bytes,
    cancel: &CancellationToken,
) -> Result<Bytes, Error> {
    loop {
        let cut = if lines.len() <= REQUEST_BYTES {
            lines.len()
        } else {
            // At a line's end.
            lines[..REQUEST_BYTES]
                .iter()
                .rposition(|&b| b == b'\n')
                .map_or(lines.len(), |i| i + 1)
        };
        let part = lines.split_to(cut);
        let last = lines.is_empty();
        let url = if last {
            format!("{path}?last=1")
        } else {
            path.to_string()
        };
        let reply = cancel
            .run_until_cancelled(api.post_lines(&url, part))
            .await
            .ok_or(Error::Cancelled)??;
        if last {
            return Ok(reply);
        }
    }
}
