//! One sync: a session, a reconcile if the server asks for one, then the
//! plan, page by page.

use std::collections::VecDeque;
use std::io::{self, Read, Write as _};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::{Bytes, BytesMut};
use coversync_protocol::{
    EndReport, Fact, FactsBatch, FactsReply, Failure, Marker, Op, Outcome, PREFIX, PlanHeader,
    PlanLine, RESERVE_BYTES, Reason, SessionStart, SessionStarted, errors,
};
use hyper::body::Incoming;
use hyper::header::{self, HeaderValue};
use hyper::{Method, Response, StatusCode};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::facts::Facts;
use crate::http::{Api, IDLE_TIMEOUT, REPLY_TIMEOUT, next_chunk, read_all, refusal};
use crate::storage::{Entry, Partial, Storage};
use crate::{Error, Observer, Options, Phase, Progress, Report, blocking};

/// How often facts and progress go to the server.
const FACTS_EVERY: Duration = Duration::from_secs(2);
/// How far back the rate looks: far enough to stay steady from file to file.
const RATE_OVER: Duration = Duration::from_secs(20);
/// Tries of one download before the network counts as lost.
const DOWNLOAD_TRIES: u32 = 4;
/// Failed facts batches in a row before the network counts as lost.
const SEND_TRIES: u32 = 4;
/// The longest the server goes without hearing from a session.
const KEEPALIVE: Duration = Duration::from_secs(60);
/// How much of a download is handed to the disk at a time.
const BUFFER_BYTES: usize = 1 << 20;

pub(crate) async fn sync(
    api: Arc<Api>,
    storage: Arc<dyn Storage>,
    options: Arc<Options>,
    reason: Reason,
    observer: Arc<dyn Observer>,
    cancel: CancellationToken,
) -> Result<Report, Error> {
    let began = Instant::now();
    let s = storage.clone();
    let _lock = blocking(move || s.lock())
        .await?
        .map_err(|e| Error::Storage(e.to_string()))?;
    // A sync that never got to its end (a crash, the power cut) may have
    // changed the folder without the server hearing of it, or without the
    // changes reaching the disk, and one cut off may have moved or deleted a
    // file unheard: the folder is checked.
    let s = storage.clone();
    let unfinished = blocking(move || s.begin_changes())
        .await?
        .map_err(|e| Error::Storage(format!("couldn't write sync state marker: {e}")))?;
    if unfinished {
        tracing::info!("the last sync left something unsettled: checking the folder");
    }
    let mut check = unfinished;
    // A check is owed: until one happens, the note stays.
    let mut owed = unfinished;
    let result = loop {
        let facts = Arc::new(Facts::default());
        let session = session(
            &api,
            &storage,
            &options,
            reason,
            check,
            &observer,
            &cancel,
            began,
            facts.clone(),
        )
        .await;
        if session.as_ref().is_ok_and(|(r, _)| r.reconciled.is_some()) {
            owed = false;
        }
        // Whatever ended the session, the token refused included.
        let s = storage.clone();
        owed |= blocking(move || facts.check_owed(s.free_bytes().ok().flatten())).await?;
        let (report, refused) = match session {
            Ok(r) => r,
            Err(e) => break Err(e),
        };
        // A step the folder refused (a file that wasn't what the server
        // thought): the server's idea of the folder is wrong, so check it.
        if refused && !check && !cancel.is_cancelled() {
            tracing::info!("files changed on the device: checking the folder");
            check = true;
            continue;
        }
        break Ok(report);
    };
    // Everything this sync did is made durable before the note goes. With a
    // check still owed it stays, and the next sync checks the folder.
    if !owed {
        let s = storage.clone();
        match blocking(move || s.end_changes()).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => tracing::warn!("couldn't flush the folder: {e}"),
            Err(e) => tracing::warn!("couldn't flush the folder: {e}"),
        }
    } else {
        tracing::info!("the next sync checks the folder");
    }
    // The flush is part of the sync's time.
    result.map(|mut report| {
        report.seconds = began.elapsed().as_secs_f64();
        report
    })
}

/// Why a sync stopped starting new work.
#[derive(Debug, Clone)]
enum Stop {
    NoSpace,
    Network(String),
    Storage(String),
    Unauthorized,
    /// A step the folder refused.
    Refused,
}

#[derive(Default)]
struct Stats {
    puts: AtomicU64,
    bytes: AtomicU64,
    moved: AtomicU64,
    deleted: AtomicU64,
    failed: Mutex<Vec<Failure>>,
    /// Downloads the last plan dropped because their content changed
    /// meanwhile, which no fresh plan has made up for.
    gone: AtomicU64,
    puts_total: AtomicU64,
    bytes_total: AtomicU64,
    /// Bytes still to arrive for the downloads under way.
    owed: AtomicU64,
    /// Their paths.
    downloading: Mutex<Vec<String>>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

struct Ctx {
    api: Arc<Api>,
    storage: Arc<dyn Storage>,
    observer: Arc<dyn Observer>,
    facts: Arc<Facts>,
    /// `/api/sync/v1/sessions/{s}`
    base: String,
    /// The user's: stop at once.
    cancel: CancellationToken,
    /// Stop starting new work.
    halt: CancellationToken,
    /// Why, if it wasn't the user.
    stop: Mutex<Option<Stop>>,
    /// The target moved on: finish what's running, then plan again.
    changed: AtomicBool,
    stats: Stats,
    net: Arc<Semaphore>,
    disk: Arc<Semaphore>,
    sending: tokio::sync::Mutex<Sending>,
}

#[derive(Default)]
struct Sending {
    failures: u32,
    last_bytes: u64,
    /// The bytes there were at times of the last [`RATE_OVER`].
    lately: VecDeque<(Instant, u64)>,
}

impl Sending {
    /// Bytes a second, with `bytes` there `now`: none until there's a while
    /// to tell it from. What an earlier sync left of a file counts at once,
    /// so the time before the first bytes is no part of it.
    fn rate(&mut self, now: Instant, bytes: u64) -> u64 {
        if bytes == 0 {
            self.lately.clear();
            return 0;
        }
        self.lately.push_back((now, bytes));
        while self.lately.len() > 2 && now - self.lately[1].0 >= RATE_OVER {
            self.lately.pop_front();
        }
        let (at, had) = self.lately[0];
        let secs = (now - at).as_secs_f64();
        if secs < 1.0 {
            return 0;
        }
        (bytes.saturating_sub(had) as f64 / secs) as u64
    }
}

impl Ctx {
    fn stop(&self, why: Stop) {
        tracing::info!(?why, "sync stopping");
        lock(&self.stop).get_or_insert(why);
        self.halt.cancel();
    }

    /// Don't start anything new: stopped, or the target moved on.
    fn pausing(&self) -> bool {
        self.halt.is_cancelled() || self.changed.load(Ordering::Relaxed)
    }

    fn progress(&self) -> Progress {
        let s = &self.stats;
        Progress {
            files: s.puts.load(Ordering::Relaxed),
            files_total: s.puts_total.load(Ordering::Relaxed),
            bytes: s.bytes.load(Ordering::Relaxed),
            bytes_total: s.bytes_total.load(Ordering::Relaxed),
            rate: 0,
            downloading: lock(&s.downloading).clone(),
        }
    }

    /// Send facts, with progress. `always`, at the end of a phase or to
    /// keep the session alive: send even with nothing new, and every fact
    /// waiting, however many batches that takes. Otherwise one batch. Given
    /// up once `until` is cancelled.
    async fn send(&self, always: bool, until: &CancellationToken) -> Result<(), Error> {
        loop {
            self.send_one(always, until).await?;
            if !always || self.facts.unconfirmed() == 0 {
                return Ok(());
            }
        }
    }

    async fn send_one(&self, always: bool, until: &CancellationToken) -> Result<(), Error> {
        let mut sending = self.sending.lock().await;
        let mut progress = self.progress();
        progress.rate = sending.rate(Instant::now(), progress.bytes);
        self.observer.progress(&progress);
        let batch = self.facts.batch();
        if batch.done.is_empty()
            && batch.failed.is_empty()
            && !always
            && progress.bytes == sending.last_bytes
        {
            return Ok(());
        }
        sending.last_bytes = progress.bytes;
        let s = self.storage.clone();
        let free = blocking(move || free_bytes(&*s)).await?;
        let n = batch.done.len();
        let body = FactsBatch {
            done: batch.done,
            failed: batch.failed.clone(),
            progress: Some(coversync_protocol::Progress {
                files: progress.files,
                bytes: progress.bytes,
                rate: Some(progress.rate),
            }),
            free_bytes: free,
        };
        let url = format!("{}/facts", self.base);
        let sent = until
            .run_until_cancelled(self.api.post_json::<_, FactsReply>(&url, &body))
            .await
            .unwrap_or(Err(Error::Cancelled));
        match sent {
            Ok(reply) => {
                sending.failures = 0;
                self.facts.confirmed(n);
                if reply.changed {
                    self.changed.store(true, Ordering::Relaxed);
                }
                Ok(())
            }
            Err(e) => {
                self.facts.unsent(batch.failed);
                match &e {
                    Error::Cancelled => {}
                    Error::Unauthorized => self.stop(Stop::Unauthorized),
                    e if e.is_transient() => {
                        sending.failures += 1;
                        if sending.failures >= SEND_TRIES {
                            self.stop(Stop::Network(e.to_string()));
                        }
                    }
                    // The session gone (expired, or ended by another).
                    e => self.stop(Stop::Network(e.to_string())),
                }
                Err(e)
            }
        }
    }
}

/// Free space as the server should count it: what the storage has, and what
/// partial files hold, which the engine can take back.
fn free_bytes(s: &dyn Storage) -> Option<u64> {
    let free = s.free_bytes().ok().flatten()?;
    let partials = s.partials().unwrap_or_default();
    Some(
        partials
            .iter()
            .fold(free, |sum, (_, size)| sum.saturating_add(*size)),
    )
}

/// One session. Returns its report and whether a step was refused.
#[allow(clippy::too_many_arguments)]
async fn session(
    api: &Arc<Api>,
    storage: &Arc<dyn Storage>,
    options: &Arc<Options>,
    reason: Reason,
    check: bool,
    observer: &Arc<dyn Observer>,
    cancel: &CancellationToken,
    began: Instant,
    facts: Arc<Facts>,
) -> Result<(Report, bool), Error> {
    observer.phase(Phase::Starting);
    let s = storage.clone();
    let (marker, free) = blocking(move || {
        let marker = s
            .read_marker()
            .ok()
            .flatten()
            .and_then(|b| serde_json::from_slice::<Marker>(&b).ok());
        (marker, free_bytes(&*s))
    })
    .await?;
    let start = SessionStart {
        client: options.client.clone(),
        capabilities: storage.capabilities(),
        marker,
        check,
        free_bytes: free,
        reason,
    };
    let url = format!("{PREFIX}/sessions");
    let started: SessionStarted = cancel
        .run_until_cancelled(api.post_json(&url, &start))
        .await
        .ok_or(Error::Cancelled)??;
    tracing::info!(
        session = started.session,
        reconcile = started.reconcile,
        "sync session started"
    );
    let ctx = Arc::new(Ctx {
        api: api.clone(),
        storage: storage.clone(),
        observer: observer.clone(),
        facts,
        base: format!("{PREFIX}/sessions/{}", started.session),
        halt: cancel.child_token(),
        cancel: cancel.clone(),
        stop: Mutex::new(None),
        changed: AtomicBool::new(false),
        stats: Stats::default(),
        net: Arc::new(Semaphore::new(options.downloads.max(1))),
        disk: Arc::new(Semaphore::new(options.downloads.max(1) * 2)),
        sending: Default::default(),
    });
    let mut report = Report {
        target: Some(started.target.clone()),
        ..Default::default()
    };

    let ran = run(&ctx, &started, &mut report).await;
    let stop = lock(&ctx.stop).clone();
    let s = &ctx.stats;
    report.files = s.puts.load(Ordering::Relaxed);
    report.bytes = s.bytes.load(Ordering::Relaxed);
    report.moved = s.moved.load(Ordering::Relaxed);
    report.deleted = s.deleted.load(Ordering::Relaxed);
    report.failed = std::mem::take(&mut *lock(&s.failed));

    let cancelled = cancel.is_cancelled();
    let (outcome, message, again) = match (&ran, &stop) {
        (Err(Error::Unauthorized), _) | (_, Some(Stop::Unauthorized)) => {
            return Err(Error::Unauthorized);
        }
        _ if cancelled => (Outcome::Cancelled, None, None),
        // The server is still hashing or making files a listed file might
        // be: the check waits for them.
        (Err(Error::Server { code, .. }), _) if code == "preparing" => (
            Outcome::Partial,
            Some("waiting for the server to prepare files".to_string()),
            Some(Duration::from_secs(15)),
        ),
        (Err(e), _) if e.is_transient() => (
            Outcome::Partial,
            Some(e.to_string()),
            Some(Duration::from_secs(30)),
        ),
        (Err(e), _) => (Outcome::Failed, Some(e.to_string()), None),
        (Ok(()), Some(Stop::Network(m))) => (
            Outcome::Partial,
            Some(format!("connection lost: {m}")),
            Some(Duration::from_secs(30)),
        ),
        (Ok(()), Some(Stop::Storage(m))) => (Outcome::Failed, Some(m.clone()), None),
        (Ok(()), Some(Stop::NoSpace)) => (
            Outcome::Partial,
            Some("not enough free storage space".into()),
            None,
        ),
        (Ok(()), Some(Stop::Refused)) => (
            Outcome::Partial,
            Some("files changed on the device".into()),
            None,
        ),
        // Files that changed on the server mid-sync come in a later plan,
        // once the server has hashed them again.
        (Ok(()), None) if s.gone.load(Ordering::Relaxed) > 0 => (
            Outcome::Partial,
            Some(format!(
                "{} files changed on the server during sync",
                s.gone.load(Ordering::Relaxed)
            )),
            Some(Duration::from_secs(15)),
        ),
        (Ok(()), None) if report.short_bytes > 0 => (
            Outcome::Partial,
            Some(format!(
                "need {} MB more free space",
                report.short_bytes.div_ceil(1_000_000)
            )),
            None,
        ),
        (Ok(()), None) if !report.failed.is_empty() => (
            Outcome::Partial,
            Some(format!("{} files failed", report.failed.len())),
            None,
        ),
        (Ok(()), None) => (Outcome::Complete, None, None),
    };
    report.outcome = Some(outcome);
    report.message = message.clone();
    report.again = again;

    observer.phase(Phase::Ending);
    // What's left to tell the server, then the end report. Neither can
    // reach it when the network is what stopped the sync.
    let reachable = !matches!(stop, Some(Stop::Network(_)))
        && !matches!(&ran, Err(e) if e.is_transient() && e.code() != Some("preparing"));
    let (files, bytes) = (report.files, report.bytes);
    let ending = async {
        let _ = ctx.send(true, &CancellationToken::new()).await;
        let s = storage.clone();
        let free = blocking(move || free_bytes(&*s)).await.ok().flatten();
        let end = EndReport {
            result: outcome,
            message,
            files,
            bytes,
            seconds: began.elapsed().as_secs(),
            free_bytes: free,
        };
        let url = format!("{}/end", ctx.base);
        let end = serde_json::to_vec(&end).expect("reports serialize");
        let end = Some((end.into(), "application/json"));
        if let Err(e) = api.call(Method::POST, &url, end, REPLY_TIMEOUT).await {
            tracing::debug!("couldn't send the end report: {e}");
        }
    };
    if reachable {
        // Cancelled, the user wants it over: what's left is tried briefly.
        let limit = Duration::from_secs(if cancelled { 5 } else { 30 });
        let _ = tokio::time::timeout(limit, ending).await;
    }
    // The plan ran to its end, so nothing is under way and no later page
    // wants a partial file: leftovers are of contents that left the target,
    // or of puts that failed.
    if ran.is_ok() && stop.is_none() && !cancelled {
        let s = storage.clone();
        if let Err(e) = blocking(move || clear_partials(&*s)).await? {
            tracing::debug!("couldn't clear partial files: {e}");
        }
    }
    tracing::info!(?report, "sync session ended");
    Ok((report, matches!(stop, Some(Stop::Refused))))
}

async fn run(ctx: &Arc<Ctx>, started: &SessionStarted, report: &mut Report) -> Result<(), Error> {
    // Facts every couple of seconds while the plan runs, and something at
    // least every minute (a long reconcile included), so the server keeps
    // the session.
    let ticking = CancellationToken::new();
    let ticker = {
        let (ctx, ticking) = (ctx.clone(), ticking.clone());
        tokio::spawn(async move {
            let mut last = Instant::now();
            loop {
                tokio::select! {
                    _ = tokio::time::sleep(FACTS_EVERY) => {}
                    _ = ticking.cancelled() => return,
                }
                let keepalive = last.elapsed() >= KEEPALIVE;
                if ctx.send(keepalive, &ctx.cancel).await.is_ok() && keepalive {
                    last = Instant::now();
                }
            }
        })
    };
    let result = run_plans(ctx, started, report).await;
    ticking.cancel();
    let _ = ticker.await;
    result
}

async fn run_plans(
    ctx: &Arc<Ctx>,
    started: &SessionStarted,
    report: &mut Report,
) -> Result<(), Error> {
    if started.reconcile {
        let done = crate::reconcile::reconcile(
            &ctx.api,
            &started.session,
            &ctx.storage,
            &*ctx.observer,
            &ctx.cancel,
        )
        .await?;
        tracing::info!(?done, "reconciled");
        let marker = serde_json::to_vec(&Marker {
            device: started.device,
            epoch: done.epoch.clone(),
        })
        .expect("markers serialize");
        let s = ctx.storage.clone();
        blocking(move || s.write_marker(&marker))
            .await?
            .map_err(|e| Error::Storage(format!("couldn't write device marker: {e}")))?;
        ctx.observer.phase(Phase::Marked);
        report.reconciled = Some(done);
    }

    loop {
        ctx.changed.store(false, Ordering::Relaxed);
        ctx.stats.gone.store(0, Ordering::Relaxed);
        plan(ctx, report).await?;
        if ctx.halt.is_cancelled() {
            return Ok(());
        }
        // What this plan did goes to the server before a fresh one is made
        // from it.
        ctx.send(true, &ctx.cancel).await?;
        if !ctx.changed.load(Ordering::Relaxed) {
            return Ok(());
        }
        tracing::info!("planning again: the Library may have changed");
    }
}

/// A plan page: the steps to take in order, the downloads that follow them
/// (the server lists every one after all the steps), and the cursor for the
/// next page.
#[derive(Default)]
struct Page {
    header: Option<PlanHeader>,
    steps: Vec<Op>,
    puts: Vec<PutOp>,
    next: Option<String>,
}

async fn fetch_page(api: Arc<Api>, base: String, after: Option<String>) -> Result<Page, Error> {
    let url = match &after {
        None => format!("{base}/plan"),
        Some(c) => format!("{base}/plan?after={c}"),
    };
    read_page(&api.get(&url).await?)
}

fn read_page(body: &[u8]) -> Result<Page, Error> {
    let mut page = Page::default();
    let mut ended = false;
    for line in body.split(|&b| b == b'\n') {
        if line.trim_ascii().is_empty() {
            continue;
        }
        match PlanLine::parse(line)
            .map_err(|e| Error::Protocol(format!("invalid plan line: {e}")))?
        {
            PlanLine::Header(h) => page.header = Some(h),
            // The hash becomes part of a file's name.
            PlanLine::Op(Op::Put { hash, .. }) if !is_hash(&hash) => {
                return Err(Error::Protocol(format!("invalid hash in plan: {hash:?}")));
            }
            PlanLine::Op(Op::Put {
                path,
                hash,
                size,
                replace,
                ..
            }) => page.puts.push(PutOp {
                path,
                hash,
                size,
                replace,
            }),
            PlanLine::Op(step) => page.steps.push(step),
            PlanLine::End(e) => {
                page.next = e.next;
                ended = true;
            }
        }
    }
    if !ended {
        return Err(Error::Protocol("plan page missing end marker".into()));
    }
    Ok(page)
}

/// Run one plan, from its first page.
async fn plan(ctx: &Arc<Ctx>, report: &mut Report) -> Result<(), Error> {
    let mut puts = JoinSet::new();
    let result = pages(ctx, report, &mut puts).await;
    // Downloads under way finish (or, cancelled, stop at once).
    puts.join_all().await;
    result
}

/// Take the plan's steps, page by page, and start its downloads in `puts`.
async fn pages(ctx: &Arc<Ctx>, report: &mut Report, puts: &mut JoinSet<()>) -> Result<(), Error> {
    // The next page comes while one runs.
    let mut fetching = JoinSet::new();
    fetching.spawn(fetch_page(ctx.api.clone(), ctx.base.clone(), None));
    let mut first = true;
    let mut putting = false;
    while let Some(page) = ctx
        .cancel
        .run_until_cancelled(fetching.join_next())
        .await
        .ok_or(Error::Cancelled)?
    {
        let page = page.map_err(|e| Error::Protocol(format!("plan fetch task failed: {e}")))??;
        if first {
            first = false;
            let header = page
                .header
                .ok_or_else(|| Error::Protocol("plan missing header".into()))?;
            let t = header.totals;
            tracing::info!(target = header.target, totals = ?t, "planned");
            // A fresh plan holds only what's left: the totals are what's
            // done so far and that.
            let s = &ctx.stats;
            s.puts_total
                .store(s.puts.load(Ordering::Relaxed) + t.put, Ordering::Relaxed);
            s.bytes_total.store(
                s.bytes.load(Ordering::Relaxed) + t.put_bytes,
                Ordering::Relaxed,
            );
            report.preparing = t.preparing;
            report.short_bytes = t.short_bytes;
            report.target = Some(header.target);
            ctx.observer.phase(Phase::Planned { totals: t });
        }
        if let Some(after) = page.next
            && !ctx.pausing()
        {
            fetching.spawn(fetch_page(ctx.api.clone(), ctx.base.clone(), Some(after)));
        }
        if !page.steps.is_empty() {
            ordered_steps(ctx, page.steps).await?;
            if ctx.pausing() {
                return Ok(());
            }
            // The server hears of them before the downloads.
            let _ = ctx.send(true, &ctx.cancel).await;
        }
        for put in page.puts {
            if ctx.pausing() {
                return Ok(());
            }
            if !putting {
                putting = true;
                ctx.observer.phase(Phase::Putting);
            }
            start_put(ctx, put, puts).await;
        }
        if ctx.pausing() {
            return Ok(());
        }
    }
    Ok(())
}

/// Deletes, mkdirs, moves and rmdirs, in order, each checked with a stat.
/// One that the folder refuses stops the sync: later steps may count on it.
async fn ordered_steps(ctx: &Arc<Ctx>, ops: Vec<Op>) -> Result<(), Error> {
    let c = ctx.clone();
    let refused = blocking(move || {
        for op in ops {
            if c.cancel.is_cancelled() {
                return false;
            }
            if !step(&c, op) {
                return true;
            }
        }
        false
    })
    .await?;
    if refused {
        ctx.stop(Stop::Refused);
    }
    Ok(())
}

/// One step; false if the folder refused it.
fn step(ctx: &Ctx, op: Op) -> bool {
    let s = &*ctx.storage;
    let refuse = |op: &str, path: &str, hash: Option<String>, error: &str, detail: String| {
        tracing::info!(op, path, error, detail, "a step was refused");
        ctx.facts.failed(Failure {
            op: op.into(),
            path: path.into(),
            hash,
            error: error.into(),
            detail: Some(detail),
        });
        false
    };
    match op {
        Op::Delete { path, size, hash } => {
            match s.stat(&path) {
                Ok(None) => {}
                Ok(Some(Entry::File { size: found })) if found == size => {
                    if let Err(e) = s.remove_file(&path)
                        && e.kind() != io::ErrorKind::NotFound
                    {
                        return refuse("delete", &path, hash, errors::IO, e.to_string());
                    }
                }
                Ok(found) => {
                    return refuse(
                        "delete",
                        &path,
                        hash,
                        errors::CHANGED,
                        format!("local file doesn't match server state: {found:?}"),
                    );
                }
                Err(e) => return refuse("delete", &path, hash, errors::IO, e.to_string()),
            }
            ctx.facts.done(Fact::Delete { path, hash });
            ctx.stats.deleted.fetch_add(1, Ordering::Relaxed);
        }
        Op::Mkdir { path } => {
            // A folder that can't be made fails its puts, one by one.
            if let Err(e) = s.create_dirs(&path) {
                tracing::info!(path, "couldn't make a folder: {e}");
            }
        }
        Op::Move {
            from,
            path,
            size,
            hash,
        } => {
            let src = match s.stat(&from) {
                Ok(src) => src,
                Err(e) => return refuse("move", &from, Some(hash), errors::IO, e.to_string()),
            };
            if src == Some(Entry::File { size }) {
                if let Err(e) = s.rename(&from, &path) {
                    return refuse("move", &from, Some(hash), errors::IO, e.to_string());
                }
            } else if src.is_some() || s.stat(&path).ok().flatten() != Some(Entry::File { size }) {
                // Done before only if the source has gone and the
                // destination is what it should be.
                return refuse(
                    "move",
                    &from,
                    Some(hash),
                    errors::CHANGED,
                    format!("local file doesn't match server state: {src:?}"),
                );
            }
            ctx.facts.done(Fact::Move { from, path, hash });
            ctx.stats.moved.fetch_add(1, Ordering::Relaxed);
        }
        Op::Rmdir { path } => {
            if let Err(e) = s.remove_dir(&path) {
                tracing::debug!(path, "couldn't remove a folder: {e}");
            }
        }
        Op::Put { .. } => unreachable!("puts aren't ordered steps"),
    }
    true
}

#[derive(Clone)]
struct PutOp {
    path: String,
    hash: String,
    size: u64,
    replace: bool,
}

/// Start a download once there's a free slot and room for it.
async fn start_put(ctx: &Arc<Ctx>, put: PutOp, puts: &mut JoinSet<()>) {
    let disk = tokio::select! {
        p = ctx.disk.clone().acquire_owned() => p.expect("never closed"),
        _ = ctx.halt.cancelled() => return,
    };
    // Collect finished downloads, so the set stays small.
    while puts.try_join_next().is_some() {}
    // The plan counts on each replacement freeing its old file once it's
    // done, and on partial files going: wait for the downloads under way,
    // then take back what earlier ones left, before calling the storage full.
    let mut cleared = false;
    while !room_for(ctx, &put).await {
        match ctx.halt.run_until_cancelled(puts.join_next()).await {
            None => return,
            Some(Some(done)) => done.expect("downloads don't panic"),
            Some(None) if !cleared => {
                cleared = true;
                tracing::info!("taking back room from old partial files");
                let s = ctx.storage.clone();
                let _ = blocking(move || clear_partials(&*s)).await;
            }
            Some(None) => return ctx.stop(Stop::NoSpace),
        }
        if ctx.pausing() {
            return;
        }
    }
    let net = tokio::select! {
        p = ctx.net.clone().acquire_owned() => p.expect("never closed"),
        _ = ctx.halt.cancelled() => return,
    };
    if ctx.pausing() {
        return;
    }
    ctx.stats.owed.fetch_add(put.size, Ordering::Relaxed);
    lock(&ctx.stats.downloading).push(put.path.clone());
    let c = ctx.clone();
    puts.spawn(async move {
        let size = put.size;
        // This file's bytes on the storage, or on their way to it.
        let mut counted = 0;
        let mut result = download(&c, &put, net, &mut counted).await;
        if matches!(result, Err(Halt::Mismatch)) {
            // Bytes that don't match their hash: the file changed on the
            // server mid-download (the next try finds it gone), or they
            // were damaged on the way. Once more, from the start.
            result = match c.net.clone().acquire_owned().await {
                Ok(net) => match download(&c, &put, net, &mut counted).await {
                    Err(Halt::Mismatch) => Err(Halt::File(
                        errors::IO,
                        "downloaded file failed hash verification".into(),
                    )),
                    other => other,
                },
                Err(_) => Err(Halt::Cancelled),
            };
        }
        // What it still owed, it won't now.
        c.stats
            .owed
            .fetch_sub(size - counted.min(size), Ordering::Relaxed);
        lock(&c.stats.downloading).retain(|path| *path != put.path);
        match result {
            Ok(()) => {}
            Err(Halt::Gone) => {
                c.stats.gone.fetch_add(1, Ordering::Relaxed);
            }
            Err(Halt::File(error, detail)) => {
                tracing::info!(path = put.path, error, detail, "a download failed");
                let failure = Failure {
                    op: "put".into(),
                    path: put.path,
                    hash: Some(put.hash),
                    error: error.into(),
                    detail: Some(detail),
                };
                lock(&c.stats.failed).push(failure.clone());
                c.facts.failed(failure);
            }
            Err(Halt::Stop(stop)) => c.stop(stop),
            Err(Halt::Cancelled | Halt::Mismatch) => {}
        }
        drop(disk);
    });
}

/// Whether the storage has room for the rest of `put`, beside the downloads
/// under way. The plan was fitted to the free space; this catches anything
/// else filling the storage meanwhile. A replacement frees its old file once
/// it's done, so it may use the reserve the server keeps.
async fn room_for(ctx: &Ctx, put: &PutOp) -> bool {
    let s = ctx.storage.clone();
    let name = partial_name(&put.hash, &put.path);
    let Ok((Ok(Some(free)), have)) = blocking(move || (s.free_bytes(), s.partial_len(&name))).await
    else {
        return true;
    };
    let have = have.ok().flatten().unwrap_or(0);
    let owed = ctx.stats.owed.load(Ordering::Relaxed);
    let margin = if put.replace { 0 } else { RESERVE_BYTES / 2 };
    free >= owed
        .saturating_add(put.size.saturating_sub(have))
        .saturating_add(margin)
}

/// Remove every partial file, with no download under way.
fn clear_partials(s: &dyn Storage) -> io::Result<()> {
    let partials = s.partials()?;
    partials
        .iter()
        .try_for_each(|(name, _)| s.remove_partial(name))
}

/// Why a download ended without its file in place.
enum Halt {
    /// Its content left the target (`410 Gone`): a later plan has it.
    Gone,
    /// This file failed, with an error code and a detail.
    File(&'static str, String),
    /// The sync can't go on.
    Stop(Stop),
    Cancelled,
    /// The bytes didn't match their hash (and were thrown away).
    Mismatch,
}

/// Where a storage error leaves a download.
fn storage_halt(e: &io::Error, what: &str) -> Halt {
    use io::ErrorKind as K;
    match e.kind() {
        K::StorageFull | K::QuotaExceeded => Halt::Stop(Stop::NoSpace),
        K::InvalidFilename => Halt::File(errors::PATH_TOO_LONG, format!("{what}: {e}")),
        K::ReadOnlyFilesystem => Halt::Stop(Stop::Storage(format!("{what}: {e}"))),
        // This path's own trouble: a bad name for the storage, a folder in
        // the way, a link, a file too big for it (FAT32's 4 GiB).
        K::InvalidInput
        | K::FileTooLarge
        | K::IsADirectory
        | K::NotADirectory
        | K::AlreadyExists
        | K::DirectoryNotEmpty
        | K::PermissionDenied
        | K::NotFound => Halt::File(errors::IO, format!("{what}: {e}")),
        _ => Halt::Stop(Stop::Storage(format!("{what}: {e}"))),
    }
}

fn is_hash(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Each destination's own partial file: the same content can go to two
/// paths at once (a cover in each disc's folder).
fn partial_name(hash: &str, path: &str) -> String {
    format!("{hash}-{}", &blake3::hash(path.as_bytes()).to_hex()[..16])
}

/// Download `put` into its partial file, resuming what's there, then
/// flush it and put it in place.
async fn download(
    ctx: &Arc<Ctx>,
    put: &PutOp,
    net: OwnedSemaphorePermit,
    counted: &mut u64,
) -> Result<(), Halt> {
    let name = partial_name(&put.hash, &put.path);
    let mut tries = 0;
    let written = loop {
        let (s, n) = (ctx.storage.clone(), name.clone());
        let have = blocking(move || s.partial_len(&n))
            .await
            .map_err(|e| Halt::Stop(Stop::Storage(e.to_string())))?
            .map_err(|e| storage_halt(&e, "partial file"))?
            .unwrap_or(0)
            .min(put.size);
        // All there already (the last sync stopped before putting it in
        // place): there's nothing to ask for, only its hash to check.
        let mut resume = true;
        let mut body = None;
        if have < put.size {
            let res = match request(ctx, put, have).await {
                Ok(res) => res,
                Err(Error::Cancelled) => return Err(Halt::Cancelled),
                Err(Error::Unauthorized) => return Err(Halt::Stop(Stop::Unauthorized)),
                Err(e) if e.is_transient() => {
                    retry(ctx, &mut tries, e).await?;
                    continue;
                }
                Err(Error::Server { status: 410, .. }) => return Err(Halt::Gone),
                Err(e) => return Err(Halt::File(errors::IO, e.to_string())),
            };
            resume = res.status() == StatusCode::PARTIAL_CONTENT;
            body = Some(res.into_body());
        }
        recount(&ctx.stats, counted, if resume { have } else { 0 });

        // The disk gets the bytes on a thread of its own, hashing them on
        // the way, so the network never waits for a write.
        let (tx, rx) = mpsc::channel::<Bytes>(4);
        let (s, n, cancel) = (ctx.storage.clone(), name.clone(), ctx.cancel.clone());
        let writer = tokio::task::spawn_blocking(move || write(&*s, &n, resume, &cancel, rx));
        let streamed = match body {
            Some(body) => stream(ctx, body, tx, counted).await,
            None => {
                drop(tx);
                Ok(())
            }
        };
        let written = writer
            .await
            .map_err(|e| Halt::Stop(Stop::Storage(e.to_string())))?;
        match (streamed, written) {
            (Ok(()), Ok(written)) => break written,
            // What came is kept, for the next sync to resume.
            _ if ctx.cancel.is_cancelled() => return Err(Halt::Cancelled),
            (_, Err(e)) => {
                let halt = storage_halt(&e, "writing");
                if matches!(halt, Halt::Stop(Stop::NoSpace)) {
                    // Its room goes back; it starts over when there's more.
                    let s = ctx.storage.clone();
                    let _ = blocking(move || s.remove_partial(&name)).await;
                }
                return Err(halt);
            }
            (Err(e), Ok(_)) => retry(ctx, &mut tries, e).await?,
        }
    };
    // The network's part is done: the next download can start while this
    // one is flushed.
    drop(net);
    let (c, p) = (ctx.clone(), put.clone());
    blocking(move || finish(&c, &name, p, written))
        .await
        .map_err(|e| Halt::Stop(Stop::Storage(e.to_string())))?
}

/// Ask for `put`'s content from byte `have` on: the reply, or the refusal.
async fn request(ctx: &Ctx, put: &PutOp, have: u64) -> Result<Response<Incoming>, Error> {
    let value = |v: String| HeaderValue::from_str(&v).expect("a valid header");
    let mut headers = Vec::new();
    if have > 0 {
        headers.push((header::RANGE, value(format!("bytes={have}-"))));
        headers.push((header::IF_RANGE, value(format!("\"{}\"", put.hash))));
    }
    let url = format!("{PREFIX}/content/{}", put.hash);
    let asked = async {
        let res = ctx.api.send(Method::GET, &url, &headers, None).await?;
        let status = res.status();
        if status.is_success() {
            return Ok(res);
        }
        let body = read_all(res.into_body()).await.unwrap_or_default();
        Err(refusal(status, &body))
    };
    ctx.cancel
        .run_until_cancelled(asked)
        .await
        .unwrap_or(Err(Error::Cancelled))
}

/// A try of a download failed: wait before the next, or give the network up.
async fn retry(ctx: &Ctx, tries: &mut u32, why: Error) -> Result<(), Halt> {
    *tries += 1;
    if *tries >= DOWNLOAD_TRIES {
        return Err(Halt::Stop(Stop::Network(match why {
            Error::Network(why) => why,
            other => other.to_string(),
        })));
    }
    let wait = tokio::time::sleep(Duration::from_millis(500 << *tries));
    let waited = ctx.cancel.run_until_cancelled(wait).await;
    waited.ok_or(Halt::Cancelled)
}

/// Set this file's share of the progress to `now` bytes, and what it still
/// owes the storage to match.
fn recount(stats: &Stats, counted: &mut u64, now: u64) {
    if now > *counted {
        stats.bytes.fetch_add(now - *counted, Ordering::Relaxed);
        stats.owed.fetch_sub(now - *counted, Ordering::Relaxed);
    } else {
        stats.bytes.fetch_sub(*counted - now, Ordering::Relaxed);
        stats.owed.fetch_add(*counted - now, Ordering::Relaxed);
    }
    *counted = now;
}

/// Pass a download's body to its writer in large pieces.
async fn stream(
    ctx: &Ctx,
    mut body: Incoming,
    tx: mpsc::Sender<Bytes>,
    counted: &mut u64,
) -> Result<(), Error> {
    let mut buf = BytesMut::with_capacity(BUFFER_BYTES);
    let ended = loop {
        let chunk = ctx
            .cancel
            .run_until_cancelled(next_chunk(&mut body, IDLE_TIMEOUT))
            .await
            .unwrap_or(Err(Error::Cancelled));
        let data = match chunk {
            Ok(Some(data)) => data,
            Ok(None) => break Ok(()),
            Err(e) => break Err(e),
        };
        recount(&ctx.stats, counted, *counted + data.len() as u64);
        buf.extend_from_slice(&data);
        if buf.len() >= BUFFER_BYTES && tx.send(buf.split().freeze()).await.is_err() {
            // The writer failed: its error says why.
            return Ok(());
        }
        if buf.capacity() < BUFFER_BYTES {
            buf.reserve(BUFFER_BYTES);
        }
    };
    // What came is kept, however it ended.
    if !buf.is_empty() {
        let _ = tx.send(buf.freeze()).await;
    }
    ended
}

/// A partial file, open for its flush, and the hash of all it holds.
type Written = (Box<dyn Partial>, blake3::Hasher);

/// A file read that fails once the sync is cancelled: hashing a large
/// partial file on a slow card takes a while.
struct Cancellable<'a, R>(R, &'a CancellationToken);

impl<R: Read> Read for Cancellable<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.1.is_cancelled() {
            return Err(io::Error::other("canceled"));
        }
        self.0.read(buf)
    }
}

/// The writer: the partial file, appended to or begun again, hashed as it
/// goes (from its start, when resumed).
fn write(
    storage: &dyn Storage,
    name: &str,
    resume: bool,
    cancel: &CancellationToken,
    mut rx: mpsc::Receiver<Bytes>,
) -> io::Result<Written> {
    let mut file = storage.write_partial(name, resume)?;
    let mut hasher = blake3::Hasher::new();
    if resume {
        hasher.update_reader(Cancellable(storage.read_partial(name)?, cancel))?;
    }
    while let Some(buf) = rx.blocking_recv() {
        file.write_all(&buf)?;
        hasher.update(&buf);
    }
    Ok((file, hasher))
}

/// Check the download's hash, flush it and put it in place, and record the
/// fact.
fn finish(ctx: &Ctx, name: &str, put: PutOp, (mut file, hasher): Written) -> Result<(), Halt> {
    let s = &*ctx.storage;
    if hasher.finalize().to_hex().as_str() != put.hash {
        let _ = s.remove_partial(name);
        return Err(Halt::Mismatch);
    }
    file.sync().map_err(|e| storage_halt(&e, "flushing"))?;
    drop(file);
    s.publish(name, &put.path)
        .map_err(|e| storage_halt(&e, "moving file into place"))?;
    ctx.facts.done(Fact::Put {
        path: put.path,
        hash: put.hash,
        size: put.size,
    });
    ctx.stats.puts.fetch_add(1, Ordering::Relaxed);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Bugs caught: 0, False positives: 0
    #[test]
    fn a_plan_whose_hash_isnt_one_is_refused() {
        let page = |hash: &str| {
            let put = format!(r#"{{"op":"put","path":"A/1.flac","hash":"{hash}","size":5}}"#);
            read_page(format!("{put}\n{{\"next\":null}}\n").as_bytes())
        };
        assert_eq!(page(&"0f".repeat(32)).unwrap().puts.len(), 1);
        for bad in ["../../../outside", "", &"0F".repeat(32)] {
            assert!(matches!(page(bad), Err(Error::Protocol(_))), "{bad}");
        }
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn the_rate_is_that_of_the_last_while_from_the_first_bytes_on() {
        let mut sending = Sending::default();
        let start = Instant::now();
        let mut rate = |secs, bytes| sending.rate(start + Duration::from_secs(secs), bytes);
        // Moves and deletes come first.
        assert_eq!(rate(0, 0), 0);
        assert_eq!(rate(30, 0), 0);
        // 500 bytes were there already.
        assert_eq!(rate(32, 600), 0);
        assert_eq!(rate(34, 800), 100);
        assert_eq!(rate(42, 1_600), 100);
        // A stall shows, and is forgotten once it's long over.
        assert_eq!(rate(52, 1_600), 50);
        assert_eq!(rate(72, 1_600), 0);
        assert_eq!(rate(82, 2_600), 33);
        assert_eq!(rate(92, 3_600), 100);
    }
}
