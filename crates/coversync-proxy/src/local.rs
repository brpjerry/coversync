//! Tracks this computer already holds: played from its own disk.
//!
//! A computer that syncs keeps a copy of the Library. When the UI asks for
//! a track's audio (`GET /api/tracks/{id}/stream`) and the app says the
//! copy has that very file ([`LocalFiles`]), the proxy answers from the
//! copy and the server isn't asked. Anything the app doesn't vouch for goes
//! to the server as always, so being wrong about what's held costs a
//! download, never a wrong or missing track.
//!
//! What the app needs to know for that, it asks the server through
//! [`Asker`]: with this computer's token, never the window's cookies.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::Request;
use axum::http::header::{ACCEPT_ENCODING, AUTHORIZATION, CACHE_CONTROL};
use axum::http::{HeaderName, HeaderValue, Method, StatusCode};
use axum::response::Response;
use tower::ServiceExt;
use tower_http::services::ServeFile;

use crate::HttpsClient;
use crate::upstream::Upstream;

/// On an answer the proxy gave from this computer's copy.
pub const HEADER: HeaderName = HeaderName::from_static("coversync-local");

/// What this computer holds of a server's Library.
pub trait LocalFiles: Send + Sync {
    /// The file the server would send for the track `id`
    /// (`/api/tracks/{id}/stream`), if this computer holds it. Called on a
    /// thread that may block briefly; whatever takes longer (asking the
    /// server what's held) is started here and answered next time.
    fn track(&self, id: i64, ask: &Asker) -> Option<PathBuf>;
}

/// Asks the server something for the app itself, as this computer's
/// device. Without a token it has nothing to ask with.
#[derive(Clone)]
pub struct Asker {
    pub(crate) client: HttpsClient,
    pub(crate) upstream: Arc<Upstream>,
    pub(crate) timeout: Duration,
}

impl Asker {
    /// The server asked.
    pub fn server(&self) -> &Upstream {
        &self.upstream
    }

    /// `GET`s `path` (below the server's prefix: `/api/sync/v1/inventory`)
    /// and returns the answer's body, if the server said yes.
    pub async fn get(&self, path: &str) -> Result<Vec<u8>, String> {
        let upstream = &self.upstream;
        let authorization = upstream
            .authorization()
            .ok_or("device isn't paired with this server")?;
        let req = Request::get(upstream.api(path))
            .header(AUTHORIZATION, authorization)
            .header(ACCEPT_ENCODING, "identity")
            .body(Body::empty())
            .expect("a valid request");
        let res = crate::ask(&self.client, upstream, req, self.timeout)
            .await
            .map_err(|unreachable| unreachable.to_string())?;
        if !res.status().is_success() {
            return Err(format!("server returned HTTP {}", res.status()));
        }
        Ok(res.into_body().to_vec())
    }
}

/// The track a request is for the audio of, if it is: `path` is below the
/// server's prefix.
pub(crate) fn track_asked(method: &Method, path: &str) -> Option<i64> {
    if !matches!(*method, Method::GET | Method::HEAD) {
        return None;
    }
    let id = path.strip_prefix("/api/tracks/")?.strip_suffix("/stream")?;
    id.parse().ok()
}

/// Answers a request for a track's audio with the file at `path`, as the
/// server answers one: the whole file, or the range asked for.
pub(crate) async fn serve(path: PathBuf, req: Request) -> Response {
    let Ok(res) = ServeFile::new(path).oneshot(req).await;
    let mut res = res.map(Body::new);
    // As the server's own answer for a track: errors aren't kept.
    let served = res.status().is_success() || res.status() == StatusCode::NOT_MODIFIED;
    let cache = match served {
        true => "private, max-age=3600",
        false => "no-store",
    };
    let headers = res.headers_mut();
    headers.insert(CACHE_CONTROL, HeaderValue::from_static(cache));
    headers.insert(HEADER, HeaderValue::from_static("1"));
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    // Bugs caught: 0, False positives: 0
    #[test]
    fn only_a_tracks_audio_is_answered_from_the_copy() {
        let get = |path| track_asked(&Method::GET, path);
        assert_eq!(get("/api/tracks/12/stream"), Some(12));
        // A Library's ids are negative.
        assert_eq!(get("/api/tracks/-4000000017/stream"), Some(-4_000_000_017));
        assert_eq!(
            track_asked(&Method::HEAD, "/api/tracks/12/stream"),
            Some(12)
        );
        for other in [
            "/api/tracks/12",
            "/api/tracks/12/stream/",
            "/api/tracks//stream",
            "/api/tracks/1.5/stream",
            "/api/tracks/../12/stream",
            "/api/tracks/99999999999999999999/stream",
            "/api/albums/12/cover",
            "/coversync/api/tracks/12/stream",
        ] {
            assert_eq!(get(other), None, "{other}");
        }
        assert_eq!(track_asked(&Method::POST, "/api/tracks/12/stream"), None);
    }
}
