//! How the app's own pages (the fallback page and the settings page) call
//! the app's commands.
//!
//! The page side is `ui/bridge.js`: it sends each command as a POST to the
//! app's own origin ([`crate::pages::BRIDGE`]). Only the app's pages can do
//! that: the scheme is local, so a server's pages can't reach it, and
//! [`allowed`] checks each request's origin and the page the window shows
//! regardless.
//!
//! A server's pages have commands of their own, far fewer, which go through
//! their proxy instead: see [`coversync_proxy::AppCommands`].

use serde::{Deserialize, Serialize};

use coversync_desktop_core::Problem;

use crate::ffi::qt;
use crate::pages;

/// A command from one of the app's own pages.
#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", content = "args", rename_all = "snake_case")]
pub enum Request {
    Status {},
    /// Opens a server (or, without one, the one in use again), signed in as
    /// it is: with this computer's token if it's paired, by the server's
    /// own login if not. `without_token` leaves the token out even for a
    /// paired server (it couldn't be had, or the server refused it), so the
    /// server's own login shows.
    Connect {
        server: Option<String>,
        #[serde(default)]
        without_token: bool,
    },
    /// Whether an address is a coversync server, and whether this computer
    /// is paired with it. Changes nothing.
    Check {
        server: String,
    },
    /// Pairs this computer with a server, with a code from its Add device,
    /// and opens it.
    Pair {
        server: String,
        code: String,
    },
    /// Forgets a server: its token, its cookies and its port.
    Forget {
        server: String,
    },
    /// What the settings page shows: sync on this computer
    /// ([`coversync_desktop_core::sync::Overview`]).
    Settings {},
    /// Turns background sync on, with the server the window shows, or off.
    SyncTurn {
        on: bool,
    },
    /// Opens the desktop's folder chooser for the folder the copy of the
    /// Library is kept in, and keeps what's chosen. The page never names a
    /// path itself.
    SyncChooseFolder {},
    /// Closes the settings page, back to the page under it.
    CloseSettings {},
}

impl Request {
    pub fn read(body: &[u8]) -> Result<Self, Problem> {
        serde_json::from_slice(body).map_err(|err| Problem::new("Unknown command", err.to_string()))
    }
}

/// Whether a command may run: sent from the app's own origin, while the
/// window shows one of the app's pages (the settings page over a server's
/// counts: `page` is then the settings page's address).
pub fn allowed(initiator: &str, page: &str) -> bool {
    initiator.trim_end_matches('/') == pages::ORIGIN && pages::is_app_page(page)
}

/// Where a command's answer goes: the page's pending call. Any thread.
pub struct Reply {
    id: u64,
}

impl Reply {
    pub fn new(id: u64) -> Self {
        Self { id }
    }

    pub fn ok(self, value: impl Serialize) {
        self.send(&serde_json::json!({ "ok": true, "value": value }));
    }

    pub fn err(self, problem: Problem) {
        problem.log();
        self.send(&serde_json::json!({ "ok": false, "error": problem }));
    }

    pub fn result(self, result: Result<impl Serialize, Problem>) {
        match result {
            Ok(value) => self.ok(value),
            Err(problem) => self.err(problem),
        }
    }

    fn send(self, answer: &serde_json::Value) {
        qt::bridge_reply(self.id, answer.to_string().as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Bugs caught: 0, False positives: 0
    #[test]
    fn reads_the_pages_commands() {
        let read = |json: &str| Request::read(json.as_bytes());
        for sent in [
            r#"{"cmd":"status","args":{}}"#,
            r#"{"cmd":"check","args":{"server":"https://a/"}}"#,
            r#"{"cmd":"pair","args":{"server":"https://a/","code":"K7QM-4ZTD"}}"#,
            r#"{"cmd":"forget","args":{"server":"https://a/"}}"#,
            r#"{"cmd":"settings","args":{}}"#,
            r#"{"cmd":"sync_turn","args":{"on":true}}"#,
            r#"{"cmd":"sync_choose_folder","args":{}}"#,
            r#"{"cmd":"close_settings","args":{}}"#,
        ] {
            assert!(read(sent).is_ok(), "{sent}");
        }
        assert!(matches!(
            read(r#"{"cmd":"connect","args":{"server":"https://a/","without_token":true}}"#),
            Ok(Request::Connect { server: Some(s), without_token: true }) if s == "https://a/"
        ));
        // The server in use again, with its token.
        assert!(matches!(
            read(r#"{"cmd":"connect","args":{"server":null}}"#),
            Ok(Request::Connect {
                server: None,
                without_token: false
            })
        ));
        // Turning sync needs to say which way, and a pairing both its parts.
        assert!(read(r#"{"cmd":"sync_turn","args":{}}"#).is_err());
        assert!(read(r#"{"cmd":"pair","args":{"server":"https://a/"}}"#).is_err());
        assert!(read(r#"{"cmd":"rm","args":{}}"#).is_err());
    }

    #[test]
    fn only_the_apps_own_pages_may_send_commands() {
        let page = "coversync://app/index.html";
        assert!(allowed("coversync://app", page));
        assert!(allowed("coversync://app", pages::SETTINGS));
        assert!(allowed("coversync://app/", page));
        // A server's page, whatever the window shows.
        assert!(!allowed("http://127.0.0.1:40000", page));
        assert!(!allowed("https://coversync.example.com", page));
        assert!(!allowed("", page));
        assert!(!allowed("null", page));
        assert!(!allowed("coversync://other", page));
        // The app's origin, but the window has moved on to a server's page.
        assert!(!allowed("coversync://app", "http://127.0.0.1:40000/"));
        assert!(!allowed("coversync://app", "coversync://other/index.html"));
        let lookalike = "https://coversync.example.com/coversync://app/";
        assert!(!allowed("coversync://app", lookalike));
        // The pairing link's address is no page of the app's.
        assert!(!allowed("coversync://pair", page));
        assert!(!allowed(
            "coversync://app",
            "coversync://pair?server=x&code=y"
        ));
    }
}
