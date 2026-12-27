//! Knowing when to sync: the server's `events` stream and its `status`
//! check. [`Watch`] puts them together for a client that syncs by itself:
//! it waits for the device's quiet period after the last change, answers
//! Sync now at once, and checks the status now and then in case the stream
//! dropped without a word. Whether conditions allow a sync (unmetered
//! network, charging) is the client's to judge, from [`Watch::auto`].

use std::sync::Arc;
use std::time::Duration;

use coversync_protocol::{AutoSync, HEARTBEAT_SECONDS, PREFIX, Reason, Status, TargetEvent};
use hyper::Method;
use hyper::body::Incoming;
use hyper::header::{self, HeaderValue};
use tokio::time::Instant;

use crate::http::{Api, IDLE_TIMEOUT, next_chunk, parse, read_all, refusal};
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
    /// When the quiet period after the last change ends.
    due: Option<Instant>,
    /// The target that last change was to.
    due_for: Option<String>,
    /// Someone chose Sync now.
    requested: bool,
    stream: Option<Events>,
    reconnect_at: Instant,
    failures: u32,
    next_status: Instant,
    /// The first status check is the device waking.
    woke: bool,
    /// The next status check is the one the event stream's opening asked
    /// for: it refreshes the settings and catches Sync now, but leaves
    /// pending work to the stream's first event, which tells of the current
    /// target (and is dropped if a sync under way reaches it).
    refresh: bool,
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
            due: None,
            due_for: None,
            requested: false,
            stream: None,
            reconnect_at: now,
            failures: 0,
            next_status: now,
            woke: true,
            refresh: false,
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
            // A sync reached it, its session having checked the folder.
            self.woke = false;
            // A change heard while that sync ran, which it reached: nothing
            // left to wait for (the stream's first event, say).
            if self.due_for.as_deref() == Some(t) {
                self.due = None;
                self.due_for = None;
            }
            self.synced = Some(t.to_string());
        }
    }

    /// Ask for a status check soon, say when the device joined a network.
    pub fn check_soon(&mut self) {
        self.refresh = false;
        self.next_status = Instant::now();
    }

    fn enabled(&self) -> bool {
        self.auto.is_none_or(|a| a.enabled)
    }

    fn quiet(&self) -> Duration {
        Duration::from_secs(self.auto.unwrap_or_default().quiet_seconds.into())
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
            if std::mem::take(&mut self.requested) {
                self.due = None;
                return Ok(Some(Reason::User));
            }
            if self.due.is_some_and(|due| due <= now) {
                self.due = None;
                if self.enabled() {
                    return Ok(Some(Reason::Event));
                }
            }
            if self.next_status <= now {
                // Still waking until a status has been read.
                let reason = if self.woke {
                    Reason::Wake
                } else {
                    Reason::Timer
                };
                if let Some(reason) = self.check(reason).await? {
                    return Ok(Some(reason));
                }
                continue;
            }
            if self.stream.is_none() && self.reconnect_at <= now {
                match Events::connect(&self.api).await {
                    Ok(events) => {
                        tracing::debug!("listening for the server's events");
                        self.stream = Some(events);
                        // The stream tells of changes from now on, its first
                        // event of the target now: the status, read again,
                        // has the settings as they are (they may have
                        // changed during a first sync) and a Sync now asked
                        // for meanwhile.
                        self.check_soon();
                        self.refresh = true;
                        self.failures = 0;
                    }
                    Err(Error::Unauthorized) => return Err(Error::Unauthorized),
                    Err(e) => self.dropped(&e),
                }
                continue;
            }
            let mut wake = self.next_status;
            if let Some(due) = self.due {
                wake = wake.min(due);
            }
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
                let Ok(event) = serde_json::from_str::<TargetEvent>(data) else {
                    return;
                };
                if self.synced.as_deref() == Some(event.target.as_str()) {
                    // Reached already: an older change's wait goes too.
                    self.due = None;
                    self.due_for = None;
                    return;
                }
                // Each change starts the quiet period again: a run of edits
                // becomes one sync.
                self.due = Some(Instant::now() + self.quiet());
                self.due_for = Some(event.target);
            }
            "sync" => self.requested = true,
            "settings" => {
                if let Ok(auto) = serde_json::from_str::<AutoSync>(data) {
                    let was_off = self.auto.is_some_and(|a| !a.enabled);
                    self.auto = Some(auto);
                    if !auto.enabled {
                        self.due = None;
                    } else if was_off {
                        // Turned back on: whatever waited meanwhile is
                        // looked at now, not at the next periodic check.
                        self.check_soon();
                    }
                }
            }
            _ => {}
        }
    }

    async fn check(&mut self, reason: Reason) -> Result<Option<Reason>, Error> {
        let refresh = self.refresh;
        match status(&self.api).await {
            Ok(status) => {
                // With auto sync off, the wake's sync is still owed: only a
                // session checks the folder's marker, so it comes when auto
                // sync is turned on (or a sync is reported reached).
                let owed = reason == Reason::Wake && !status.auto.enabled;
                self.woke = owed;
                self.refresh = false;
                self.next_status = Instant::now() + STATUS_EVERY;
                self.auto = Some(status.auto);
                if status.requested {
                    self.due = None;
                    return Ok(Some(Reason::User));
                }
                // On waking, a session is worth starting even with nothing
                // pending: only it checks the folder's marker (a new or
                // emptied folder, which the server can't know of).
                let pending = status.pending.files > 0 && !refresh;
                if (pending || reason == Reason::Wake) && status.auto.enabled {
                    // A quiet period under way runs out first: a run of
                    // edits still becomes one sync.
                    if self.due.is_none() {
                        return Ok(Some(reason));
                    }
                    // The wake's sync is still owed until it can be asked
                    // for (the quiet period's comes first).
                    if reason == Reason::Wake {
                        self.woke = true;
                    }
                } else if status.pending.files == 0 && !owed {
                    // Nothing to do for this target.
                    self.synced(Some(&status.target));
                }
                Ok(None)
            }
            Err(Error::Unauthorized) => Err(Error::Unauthorized),
            Err(e) => {
                tracing::debug!("status check: {e}");
                self.next_status = Instant::now() + Duration::from_secs(60);
                Ok(None)
            }
        }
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
            let body = read_all(res.into_body(), IDLE_TIMEOUT).await?;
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
                    if self.event.is_empty() && self.data.is_empty() {
                        continue;
                    }
                    let name = std::mem::take(&mut self.event);
                    let data = std::mem::take(&mut self.data);
                    return Ok(Some((
                        if name.is_empty() {
                            "message".into()
                        } else {
                            name
                        },
                        data,
                    )));
                }
                if line.starts_with(':') {
                    continue;
                }
                let (field, value) = line.split_once(':').unwrap_or((line, ""));
                let value = value.strip_prefix(' ').unwrap_or(value);
                match field {
                    "event" => self.event = value.to_string(),
                    "data" => {
                        if !self.data.is_empty() {
                            self.data.push('\n');
                        }
                        self.data.push_str(value);
                    }
                    _ => {}
                }
            }
            if self.buf.len() > 1 << 20 {
                return Err(Error::Protocol("event exceeded maximum size".into()));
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

    fn target(w: &mut Watch, t: &str) {
        w.heard(
            "target",
            &format!(r#"{{"target":"{t}","changed_at":null}}"#),
        );
    }

    #[test]
    fn a_sync_clears_the_wait_for_what_it_reached_and_no_other() {
        // Reaching an older target leaves the wait for a newer one.
        let mut w = watch("http://127.0.0.1:9");
        target(&mut w, "t_a");
        target(&mut w, "t_b");
        w.synced(Some("t_a"));
        assert!(w.due.is_some());
        w.synced(Some("t_b"));
        assert!(w.due.is_none());

        // Events queued during a sync, read after it reached the newest:
        // the older one's wait goes when the newest is read.
        let mut w = watch("http://127.0.0.1:9");
        w.synced(Some("t_2"));
        target(&mut w, "t_1");
        assert!(w.due.is_some());
        target(&mut w, "t_2");
        assert!(w.due.is_none());
    }

    #[tokio::test]
    async fn a_check_cut_short_is_still_the_wake() {
        // A server that takes the request and never answers.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut w = watch(&format!("http://{}", listener.local_addr().unwrap()));
        let cut = tokio::time::timeout(Duration::from_millis(200), w.next()).await;
        assert!(cut.is_err());
        // The caller dropped it mid-request: the next check still wakes.
        assert!(w.woke);
        drop(listener);
    }

    #[test]
    fn auto_sync_turned_back_on_checks_at_once() {
        let mut w = watch("http://127.0.0.1:9");
        let later = Instant::now() + Duration::from_secs(600);
        w.next_status = later;
        w.heard(
            "settings",
            r#"{"enabled":false,"quiet_seconds":60,"wifi_only":true,"charging_only":false}"#,
        );
        assert_eq!(w.next_status, later);
        w.heard(
            "settings",
            r#"{"enabled":true,"quiet_seconds":60,"wifi_only":true,"charging_only":false}"#,
        );
        assert!(w.next_status <= Instant::now());
    }
}
