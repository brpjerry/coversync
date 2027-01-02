//! Knowing when to sync: the server's `events` stream says when to look at
//! its `status`, and the status says whether to sync. [`Watch`] puts them
//! together for a client that syncs by itself: it looks once the device's
//! quiet period after the last change is over, at once on Sync now, and now
//! and then in case the stream dropped without a word. Whether conditions
//! allow a sync (unmetered network, charging) is the client's to judge, from
//! [`Watch::auto`].

use std::sync::Arc;
use std::time::Duration;

use coversync_protocol::{AutoSync, HEARTBEAT_SECONDS, PREFIX, Reason, Status, TargetEvent};
use hyper::Method;
use hyper::body::Incoming;
use hyper::header::{self, HeaderValue};
use tokio::time::Instant;

use crate::http::{Api, next_chunk, parse, read_all, refusal};
use crate::{Error, Server};

/// Check the status this often too.
const STATUS_EVERY: Duration = Duration::from_secs(3600);
/// The longest the event stream goes without a word: its heartbeat, missed
/// twice.
const EVENTS_IDLE: Duration = Duration::from_secs(HEARTBEAT_SECONDS as u64 * 2 + 10);

pub(crate) async fn status(api: &Api) -> Result<Status, Error> {
    parse(&api.get(&format!("{PREFIX}/status")).await?)
}

pub struct Watch {
    api: Arc<Api>,
    auto: Option<AutoSync>,
    /// The settings [`Watch::next`] last returned for.
    told: Option<AutoSync>,
    /// The target last synced to, or found to need nothing.
    synced: Option<String>,
    /// When to look at the status next, and what for: [`Reason::Event`] for
    /// news from the stream (or what was missed without it), else
    /// [`Reason::Timer`].
    check: (Instant, Reason),
    /// The device woke, and no sync has checked its folder since.
    woke: bool,
    stream: Option<Events>,
    reconnect_at: Instant,
    failures: u32,
}

impl Watch {
    /// Listens to `server`, without a folder yet.
    pub fn new(server: &Server) -> Result<Self, Error> {
        let api = Api::new(server, env!("CARGO_PKG_VERSION"), 1)?;
        Ok(Self::with(Arc::new(api)))
    }

    pub(crate) fn with(api: Arc<Api>) -> Self {
        let now = Instant::now();
        Self {
            api,
            auto: None,
            told: None,
            synced: None,
            check: (now, Reason::Timer),
            woke: true,
            stream: None,
            reconnect_at: now,
            failures: 0,
        }
    }

    /// The device's auto-sync settings, once heard.
    pub fn auto(&self) -> Option<AutoSync> {
        self.auto
    }

    /// A sync reached `target` (its [`crate::Report::target`]): news of it
    /// is nothing new.
    pub fn synced(&mut self, target: Option<&str>) {
        if let Some(t) = target {
            // Its session checked the folder.
            self.woke = false;
            self.synced = Some(t.to_string());
        }
    }

    /// Ask for a status check soon, say when the device joined a network.
    pub fn check_soon(&mut self) {
        self.check = (Instant::now(), Reason::Timer);
    }

    /// Wait until it's time to sync, or, returning None, until the device's
    /// settings ([`Watch::auto`]) are first heard or change. Fails only when
    /// the token is refused; a network that's away is waited out.
    pub async fn next(&mut self) -> Result<Option<Reason>, Error> {
        loop {
            if self.told != self.auto {
                self.told = self.auto;
                return Ok(None);
            }
            let now = Instant::now();
            // The stream first: it tells of what changes after the status.
            if self.stream.is_none() && self.reconnect_at <= now {
                match Events::connect(&self.api).await {
                    Ok(events) => {
                        tracing::debug!("listening for the server's events");
                        self.stream = Some(events);
                        self.failures = 0;
                        self.check = (now, Reason::Event);
                    }
                    Err(Error::Unauthorized) => return Err(Error::Unauthorized),
                    Err(e) => self.dropped(&e),
                }
            }
            if self.check.0 <= now {
                if let Some(reason) = self.check().await? {
                    return Ok(Some(reason));
                }
                continue;
            }
            let mut wake = self.check.0;
            if self.stream.is_none() {
                wake = wake.min(self.reconnect_at);
            }
            let event = match self.stream.as_mut() {
                Some(stream) => tokio::select! {
                    e = stream.next() => Some(e),
                    _ = tokio::time::sleep_until(wake) => None,
                },
                None => {
                    tokio::time::sleep_until(wake).await;
                    None
                }
            };
            match event {
                None => {}
                Some(Ok(Some((name, data)))) => self.heard(&name, &data),
                Some(Ok(None)) => {
                    self.stream = None;
                    self.dropped(&Error::Network("event stream closed".into()));
                }
                Some(Err(e)) => {
                    self.stream = None;
                    if matches!(e, Error::Unauthorized) {
                        return Err(e);
                    }
                    self.dropped(&e);
                }
            }
        }
    }

    fn dropped(&mut self, e: &Error) {
        self.failures += 1;
        let wait = Duration::from_secs((1u64 << self.failures.min(6)).min(60));
        tracing::debug!("event stream: {e}; again in {wait:?}");
        self.reconnect_at = Instant::now() + wait;
    }

    fn heard(&mut self, name: &str, data: &str) {
        match name {
            "target" => {
                let known = serde_json::from_str::<TargetEvent>(data)
                    .is_ok_and(|event| self.synced == Some(event.target));
                if !known {
                    // Each change starts the quiet period again: a run of
                    // edits becomes one sync.
                    let quiet = self.auto.unwrap_or_default().quiet_seconds;
                    let quiet = Duration::from_secs(quiet.into());
                    self.check = (Instant::now() + quiet, Reason::Event);
                }
            }
            "sync" | "settings" => self.check_soon(),
            _ => {}
        }
    }

    /// Looks at the status: whether to sync, and why.
    async fn check(&mut self) -> Result<Option<Reason>, Error> {
        let status = match status(&self.api).await {
            Ok(status) => status,
            Err(Error::Unauthorized) => return Err(Error::Unauthorized),
            Err(e) => {
                tracing::debug!("status check: {e}");
                self.check.0 = Instant::now() + Duration::from_secs(60);
                return Ok(None);
            }
        };
        let next = (Instant::now() + STATUS_EVERY, Reason::Timer);
        let (_, why) = std::mem::replace(&mut self.check, next);
        self.auto = Some(status.auto);
        if status.requested {
            return Ok(Some(Reason::User));
        }
        // With auto sync off, the wake's sync is still owed.
        if !status.auto.enabled {
            return Ok(None);
        }
        // On waking, a session is worth starting even with nothing pending:
        // only it checks the folder's marker (a new or emptied folder, which
        // the server can't know of).
        if std::mem::take(&mut self.woke) {
            return Ok(Some(Reason::Wake));
        }
        if status.pending.files == 0 {
            self.synced = Some(status.target);
            return Ok(None);
        }
        // A sync that was stopped by hand counts as synced: news of its
        // target, or a new connection, doesn't start it again.
        let known = why == Reason::Event && self.synced == Some(status.target);
        Ok((!known).then_some(why))
    }
}

/// The server's event stream, read line by line.
struct Events {
    body: Incoming,
    buf: Vec<u8>,
    event: String,
    data: String,
    /// When bytes last came: the idle limit runs from then, however often
    /// a wait for them is cut short (a status check, the caller's select!).
    heard_at: Instant,
}

impl Events {
    async fn connect(api: &Api) -> Result<Self, Error> {
        let res = api
            .send(
                Method::GET,
                &format!("{PREFIX}/events?heartbeat={HEARTBEAT_SECONDS}"),
                &[(
                    header::ACCEPT,
                    HeaderValue::from_static("text/event-stream"),
                )],
                None,
            )
            .await?;
        let status = res.status();
        if !status.is_success() {
            let body = read_all(res.into_body()).await?;
            return Err(refusal(status, &body));
        }
        Ok(Self {
            body: res.into_body(),
            buf: Vec::new(),
            event: String::new(),
            data: String::new(),
            heard_at: Instant::now(),
        })
    }

    /// The next event's name and data; None when the stream ends. Each
    /// wait for bytes is cut off after [`EVENTS_IDLE`] (the heartbeat keeps
    /// a live stream talking).
    async fn next(&mut self) -> Result<Option<(String, String)>, Error> {
        loop {
            while let Some(i) = self.buf.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = self.buf.drain(..=i).collect();
                let line = String::from_utf8_lossy(&line);
                let line = line.trim_end_matches(['\n', '\r']);
                if line.is_empty() {
                    let name = std::mem::take(&mut self.event);
                    return Ok(Some((name, std::mem::take(&mut self.data))));
                }
                match line.split_once(": ") {
                    Some(("event", name)) => self.event = name.to_string(),
                    Some(("data", data)) => self.data = data.to_string(),
                    _ => {}
                }
            }
            let left = (self.heard_at + EVENTS_IDLE).saturating_duration_since(Instant::now());
            match next_chunk(&mut self.body, left).await? {
                Some(chunk) => {
                    self.heard_at = Instant::now();
                    self.buf.extend_from_slice(&chunk);
                }
                None => return Ok(None),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn watch(url: &str) -> Watch {
        let server = Server {
            url: url.into(),
            authorization: HeaderValue::from_static("Bearer cst_test"),
        };
        Watch::new(&server).unwrap()
    }

    // Bugs caught: 0, False positives: 0
    #[tokio::test]
    async fn a_check_cut_short_is_still_the_wake() {
        // A server that takes the request and never answers.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut w = watch(&format!("http://{}", listener.local_addr().unwrap()));
        let cut = tokio::time::timeout(Duration::from_millis(200), w.check()).await;
        assert!(cut.is_err());
        // The caller dropped it mid-request: the next check still wakes.
        assert!(w.woke);
        drop(listener);
    }
}
