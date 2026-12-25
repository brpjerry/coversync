//! Why a server couldn't be reached, in words for people.

use std::error::Error as StdError;
use std::fmt;
use std::io;
use std::time::Duration;

use axum::http::StatusCode;
use rustls::CertificateError;

use crate::upstream::Upstream;

/// Why the server's UI can't be shown: the server couldn't be reached,
/// didn't answer in time, answered the way a reverse proxy does when the
/// server behind it is down (502, 503 or 504), or sent the page outside
/// its origin and prefix. [`Proxy::check`](crate::Proxy::check) also gets
/// one for an address that isn't a coversync server it can use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unreachable {
    /// The server's URL.
    pub server: String,
    /// What went wrong, for people: `The connection was refused: nothing is
    /// listening at that address.`
    pub reason: String,
    /// The error underneath, when it says more than `reason` does: a name
    /// lookup's or a TLS library's own words.
    pub detail: Option<String>,
}

impl fmt::Display for Unreachable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Can't reach {}. {}", self.server, self.reason)
    }
}

impl StdError for Unreachable {}

impl Unreachable {
    pub(crate) fn new(upstream: &Upstream, reason: impl Into<String>) -> Self {
        Self {
            server: upstream.url(),
            reason: reason.into(),
            detail: None,
        }
    }

    pub(crate) fn from_error(upstream: &Upstream, err: &(dyn StdError + 'static)) -> Self {
        let (reason, detail) = describe(err);
        Self {
            detail,
            ..Self::new(upstream, reason)
        }
    }

    /// A page load's answer that means the server is down: what a reverse
    /// proxy says when the server behind it is (502, 503 or 504).
    pub(crate) fn from_status(upstream: &Upstream, status: StatusCode) -> Option<Self> {
        matches!(
            status,
            StatusCode::BAD_GATEWAY | StatusCode::SERVICE_UNAVAILABLE | StatusCode::GATEWAY_TIMEOUT
        )
        .then(|| {
            Self::new(
                upstream,
                format!(
                    "Server returned HTTP {status}. The coversync service behind the proxy may \
                     be stopped."
                ),
            )
        })
    }

    /// An error status, or a redirect that says nowhere.
    pub(crate) fn answered(upstream: &Upstream, status: StatusCode) -> Self {
        Self::from_status(upstream, status)
            .unwrap_or_else(|| Self::new(upstream, format!("Server returned HTTP {status}.")))
    }

    /// What `/api/hello` answered, when it isn't coversync's hello.
    pub(crate) fn hello_answered(upstream: &Upstream, status: StatusCode) -> Self {
        match status {
            StatusCode::NOT_FOUND => Self::new(
                upstream,
                "No /api/hello endpoint found. This address may not be a coversync server, or \
                 the server version is too old for this app.",
            ),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Self::new(
                upstream,
                format!(
                    "Server returned HTTP {status} for /api/hello. An authentication proxy in \
                     front of the server is blocking the check. To bypass the check, start the \
                     app with --server or COVERSYNC_SERVER."
                ),
            ),
            _ => Self::answered(upstream, status),
        }
    }

    /// `/api/hello` answered, but not as coversync.
    pub(crate) fn not_coversync(upstream: &Upstream) -> Self {
        Self::new(
            upstream,
            "The server at this address isn't coversync, or its version is too old for this app.",
        )
    }

    /// The server redirects to `to`, outside the origin and prefix the
    /// proxy serves it under.
    pub(crate) fn redirected(upstream: &Upstream, to: &str) -> Self {
        Self::new(
            upstream,
            format!("Server redirected to {to}. If that's the server, enter that address instead."),
        )
    }

    /// No answer had started after `timeout`.
    pub(crate) fn too_slow(upstream: &Upstream, timeout: Duration) -> Self {
        let seconds = if timeout.subsec_millis() == 0 {
            timeout.as_secs().to_string()
        } else {
            format!("{:.1}", timeout.as_secs_f64())
        };
        Self::new(
            upstream,
            format!("Server timed out after {seconds} seconds."),
        )
    }
}

/// Every error in the chain. io::Error's `source()` skips the error it
/// wraps, which is where rustls's errors are.
fn causes<'a>(err: &'a (dyn StdError + 'static)) -> Vec<&'a (dyn StdError + 'static)> {
    let mut causes = Vec::new();
    let mut next = Some(err);
    while let Some(err) = next {
        causes.push(err);
        next = match err.downcast_ref::<io::Error>().and_then(io::Error::get_ref) {
            Some(inner) => Some(inner),
            None => err.source(),
        };
    }
    causes
}

/// A sentence for people, and the innermost error's own words when they add
/// something.
fn describe(err: &(dyn StdError + 'static)) -> (String, Option<String>) {
    let causes = causes(err);
    let raw = causes.last().map(|err| err.to_string());
    let with_raw = |reason: &str| (reason.to_owned(), raw.clone());
    let alone = |reason: &str| (reason.to_owned(), None);

    if let Some(tls) = causes
        .iter()
        .find_map(|e| e.downcast_ref::<rustls::Error>())
    {
        return match tls {
            rustls::Error::InvalidCertificate(CertificateError::UnknownIssuer) => with_raw(
                "The server's certificate isn't trusted. Install its signing CA on this \
                 device.",
            ),
            rustls::Error::InvalidCertificate(
                CertificateError::Expired | CertificateError::ExpiredContext { .. },
            ) => with_raw("The server's certificate has expired."),
            rustls::Error::InvalidCertificate(
                CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. },
            ) => with_raw("The server's certificate doesn't match this hostname."),
            rustls::Error::InvalidCertificate(_) => {
                with_raw("The server's certificate isn't valid.")
            }
            _ => with_raw("TLS connection failed."),
        };
    }
    // hyper-util's name for a failed name lookup.
    if causes.iter().any(|e| e.to_string() == "dns error") {
        return with_raw("Could not resolve hostname.");
    }
    let kind = causes
        .iter()
        .find_map(|e| e.downcast_ref::<io::Error>())
        .map(io::Error::kind);
    match kind {
        Some(io::ErrorKind::ConnectionRefused) => {
            alone("Connection refused. Nothing is listening at that address.")
        }
        Some(io::ErrorKind::TimedOut) => alone("Connection timed out."),
        Some(io::ErrorKind::NetworkUnreachable | io::ErrorKind::HostUnreachable) => {
            alone("Network or host is unreachable.")
        }
        Some(
            io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::BrokenPipe
            | io::ErrorKind::UnexpectedEof,
        ) => with_raw("Connection closed before the server responded."),
        _ => with_raw("Connection failed."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct Named(&'static str, Option<io::Error>);

    impl fmt::Display for Named {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(self.0)
        }
    }

    impl StdError for Named {
        fn source(&self) -> Option<&(dyn StdError + 'static)> {
            self.1.as_ref().map(|e| e as _)
        }
    }

    #[test]
    fn says_what_went_wrong() {
        let refused = io::Error::from(io::ErrorKind::ConnectionRefused);
        let (reason, detail) = describe(&Named("tcp connect error", Some(refused)));
        assert!(reason.starts_with("Connection refused"));
        assert_eq!(detail, None, "the OS's words add nothing");

        let lookup =
            io::Error::other("failed to lookup address information: Name or service not known");
        let (reason, detail) = describe(&Named("dns error", Some(lookup)));
        assert_eq!(reason, "Could not resolve hostname.");
        assert_eq!(
            detail.as_deref(),
            Some("failed to lookup address information: Name or service not known")
        );

        let timeout = io::Error::new(io::ErrorKind::TimedOut, "deadline has elapsed");
        assert_eq!(describe(&timeout).0, "Connection timed out.");
    }

    // Bugs caught: 0, False positives: 1
    #[test]
    fn explains_certificates() {
        // As hyper-rustls hands rustls's error on: an io::Error inside another.
        let tls = |err: CertificateError| {
            io::Error::other(io::Error::new(
                io::ErrorKind::InvalidData,
                rustls::Error::InvalidCertificate(err),
            ))
        };
        let (reason, detail) = describe(&tls(CertificateError::UnknownIssuer));
        assert!(reason.contains("signing CA"), "{reason}");
        assert_eq!(
            detail.as_deref(),
            Some("invalid peer certificate: UnknownIssuer")
        );
        assert_eq!(
            describe(&tls(CertificateError::Expired)).0,
            "The server's certificate has expired."
        );
        assert_eq!(
            describe(&tls(CertificateError::NotValidForName)).0,
            "The server's certificate doesn't match this hostname."
        );
    }
}
