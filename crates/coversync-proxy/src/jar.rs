//! The servers' session cookies, kept by the proxy rather than the webview.
//!
//! Every server reaches the webview as 127.0.0.1, so a cookie the webview
//! kept would go to whichever server came next. The proxy keeps them instead,
//! apart for each server, and the webview only ever holds the proxy's own
//! cookie. coversync sets one cookie, its session; no other is kept.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::http::header::SET_COOKIE;
use axum::http::{HeaderMap, HeaderValue};
use serde_json::Value;

/// The session cookie's name, up to its value.
const SESSION: &str = "coversync_session=";

/// The servers' sessions, by the server's URL
/// ([`Upstream::url`](crate::Upstream::url)). Clones share them, so the
/// proxies of several servers can use one file.
#[derive(Clone, Default)]
pub struct Cookies(Arc<Jar>);

#[derive(Default)]
struct Jar {
    sessions: Mutex<BTreeMap<String, String>>,
    file: Option<PathBuf>,
}

impl Cookies {
    /// The sessions saved in `file`, which is written as they change,
    /// readable only by the user. A missing or unreadable file starts it
    /// empty. Without a file ([`Cookies::default`]), they last as long as it.
    pub fn open(file: PathBuf) -> Self {
        Self(Arc::new(Jar {
            sessions: Mutex::new(load(&file)),
            file: Some(file),
        }))
    }

    /// The `Cookie` header for a request to `server`.
    pub(crate) fn header(&self, server: &str) -> Option<HeaderValue> {
        let sessions = self.0.sessions.lock().expect("cookie lock");
        HeaderValue::from_str(&format!("{SESSION}{}", sessions.get(server)?)).ok()
    }

    /// Keeps the session an answer of `server` sets, or drops the one it
    /// ends, and takes its `Set-Cookie` headers out so the webview never sees
    /// them.
    pub(crate) fn take(&self, server: &str, headers: &mut HeaderMap) {
        for cookie in headers.get_all(SET_COOKIE) {
            match cookie.to_str().ok().and_then(session) {
                Some("") => self.forget(server),
                Some(session) => self.change(|sessions| {
                    let before = sessions.insert(server.to_owned(), session.to_owned());
                    before.as_deref() != Some(session)
                }),
                None => {}
            }
        }
        headers.remove(SET_COOKIE);
    }

    /// Drops the session of `server`.
    pub fn forget(&self, server: &str) {
        self.change(|sessions| sessions.remove(server).is_some());
    }

    /// The servers it holds a session of.
    pub fn servers(&self) -> Vec<String> {
        let sessions = self.0.sessions.lock().expect("cookie lock");
        sessions.keys().cloned().collect()
    }

    /// Makes a change, and saves if `change` says there was one.
    fn change(&self, change: impl FnOnce(&mut BTreeMap<String, String>) -> bool) {
        let mut sessions = self.0.sessions.lock().expect("cookie lock");
        if change(&mut sessions)
            && let Some(file) = &self.0.file
            && let Err(err) = save(file, &sessions)
        {
            tracing::warn!("couldn't save cookies to {}: {err}", file.display());
        }
    }
}

/// The session a `Set-Cookie` header sets, empty if it ends it. `None` for
/// another cookie.
fn session(cookie: &str) -> Option<&str> {
    cookie.strip_prefix(SESSION)?.split(';').next()
}

fn load(file: &Path) -> BTreeMap<String, String> {
    let read = match fs::read(file) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => return BTreeMap::new(),
        read => read.and_then(|bytes| Ok(serde_json::from_slice(&bytes)?)),
    };
    let saved: BTreeMap<String, Value> = read.unwrap_or_else(|err| {
        tracing::warn!("ignoring {}: {err}", file.display());
        BTreeMap::new()
    });
    let mut sessions = BTreeMap::new();
    for (server, saved) in saved {
        if let Value::String(session) = saved {
            sessions.insert(server, session);
            continue;
        }
        // Up to 0.2.3 it held whole cookies, by the server's origin.
        for cookie in saved.as_array().into_iter().flatten() {
            let cookie = cookie["raw_cookie"].as_str().unwrap_or_default();
            let path = cookie
                .split("; ")
                .find_map(|part| part.strip_prefix("Path="));
            if let (Some(session), Some(path)) = (session(cookie), path) {
                sessions.insert(format!("{server}{path}"), session.to_owned());
            }
        }
    }
    sessions
}

/// Replaces `file` whole, readable only by its owner.
fn save(file: &Path, sessions: &BTreeMap<String, String>) -> io::Result<()> {
    let partial = file.with_extension("json.partial");
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true).mode(0o600);
    let mut out = options.open(&partial)?;
    out.write_all(&serde_json::to_vec_pretty(sessions)?)?;
    out.sync_all()?;
    fs::rename(&partial, file)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Bugs caught: 0, False positives: 0
    #[test]
    fn a_login_from_version_0_2_3_still_works() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("cookies.json");
        let saved = r#"{
  "https://n5pro.internal": [
    {
      "raw_cookie": "coversync_session=s3cr-t_; HttpOnly; SameSite=Lax; Secure; Path=/coversync/; Max-Age=34560000",
      "path": ["/coversync/", true],
      "domain": {"HostOnly": "n5pro.internal"},
      "expires": {"AtUtc": "2028-01-31T07:49:44Z"}
    }
  ]
}"#;
        fs::write(&file, saved).unwrap();
        let jar = Cookies::open(file.clone());
        let server = "https://n5pro.internal/coversync/";
        assert_eq!(jar.header(server).unwrap(), "coversync_session=s3cr-t_");
        assert_eq!(jar.servers(), [server]);

        // Forgotten for good, now that it's saved the new way.
        jar.forget(server);
        assert!(Cookies::open(file).servers().is_empty());
    }
}
