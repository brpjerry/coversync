//! `GET /api/sync/v1/catalog`: the Library's albums with their tracks, and
//! what to sort and filter them by, for a device that keeps a copy to browse
//! without the server.

use axum::extract::State;
use axum::http::HeaderMap;
use axum::routing::get;
use axum::{Extension, Router};
use coversync_core::appearance::{self, Sortable};
use coversync_core::{Album, Collection, Track};
use serde::Serialize;
use tower_http::CompressionLevel;
use tower_http::compression::CompressionLayer;

use super::NoTarget;
use super::api::{Answer, Problem, blocking, device, json_or_unchanged};
use crate::auth::Access;
use crate::{AppState, Shared};

pub fn router() -> Router<Shared> {
    Router::new()
        .route("/api/sync/v1/catalog", get(catalog))
        // Megabytes of text, about a tenth of that compressed.
        .layer(CompressionLayer::new().quality(CompressionLevel::Fastest))
}

#[derive(Serialize)]
struct Catalog {
    appearance: Appearance,
    /// As `/api/albums?collection=library` has them.
    albums: Vec<CatalogAlbum>,
}

/// How the web UI browses albums, as set in Appearance.
#[derive(Serialize)]
struct Appearance {
    sorts: Vec<Choice>,
    filters: Vec<Choice>,
    cover_size: u32,
}

/// A tag to sort or filter by.
#[derive(Serialize)]
struct Choice {
    id: String,
    label: String,
}

#[derive(Serialize)]
struct CatalogAlbum {
    #[serde(flatten)]
    album: Album,
    tracks: Vec<CatalogTrack>,
}

/// What a tracklist and a player need of a track.
#[derive(Serialize)]
struct CatalogTrack {
    id: i64,
    title: String,
    artist: String,
    track_no: Option<u32>,
    disc_no: Option<u32>,
    disc_total: Option<u32>,
    duration_ms: u64,
    format: String,
    sample_rate: Option<u32>,
    bit_depth: Option<u8>,
    bitrate: Option<u32>,
}

impl From<Track> for CatalogTrack {
    fn from(t: Track) -> Self {
        Self {
            id: t.id,
            title: t.title,
            artist: t.artist,
            track_no: t.track_no,
            disc_no: t.disc_no,
            disc_total: t.disc_total,
            duration_ms: t.duration_ms,
            format: t.format,
            sample_rate: t.sample_rate,
            bit_depth: t.bit_depth,
            bitrate: t.bitrate,
        }
    }
}

/// What was picked of `offered`, in the order Appearance has it.
fn choices(picked: &[String], offered: Vec<Sortable>) -> Vec<Choice> {
    picked
        .iter()
        .filter_map(|id| offered.iter().find(|o| o.id == *id))
        .map(|o| Choice {
            id: o.id.clone(),
            label: o.label.clone(),
        })
        .collect()
}

fn read(s: &AppState) -> coversync_core::Result<Catalog> {
    let setup = s.lib.appearance()?;
    let custom = s.lib.library_setup()?.rules.custom_tags;
    let owned = |keys: Vec<&str>| keys.into_iter().map(String::from).collect::<Vec<_>>();
    let albums = crate::ops::albums::load_albums_and_tracks(
        s,
        Collection::Library,
        &owned(setup.extra_sort_keys()),
        &owned(setup.filter_keys()),
    )?;
    Ok(Catalog {
        appearance: Appearance {
            sorts: choices(&setup.sort_tabs, appearance::sortable_with_custom(&custom)),
            filters: choices(
                &setup.filter_tags,
                appearance::filterable_with_custom(&custom),
            ),
            cover_size: setup.cover_size,
        },
        albums: albums
            .into_iter()
            .map(|(album, tracks)| CatalogAlbum {
                album,
                tracks: tracks.into_iter().map(Into::into).collect(),
            })
            .collect(),
    })
}

/// Without a Library folder it's `503 no_library`, not an empty catalog: the
/// device keeps the copy it has.
async fn catalog(
    State(state): State<Shared>,
    Extension(access): Extension<Access>,
    headers: HeaderMap,
) -> Answer {
    device(&access)?;
    let body = blocking(move || {
        let catalog = read(&state).map_err(Problem::failed)?;
        // Checked last: a folder that went away meanwhile reads as empty.
        if state
            .lib
            .sync_location()
            .map_err(Problem::failed)?
            .is_none()
        {
            return Err(NoTarget::NoLibrary.into());
        }
        serde_json::to_vec(&catalog).map_err(Problem::failed)
    })
    .await?;
    Ok(json_or_unchanged(&headers, body))
}

#[cfg(test)]
mod tests {
    use axum::http::{StatusCode, header};
    use axum::response::Response;
    use coversync_core::hide::HideTracks;
    use serde_json::{Value, json};

    use super::super::tests::{Daemon, json as body, tags, write_track};
    use crate::auth::store::Scope;

    async fn ask(d: &Daemon, token: &str, etag: Option<&str>) -> Response {
        let known: Vec<_> = etag.iter().map(|e| (header::IF_NONE_MATCH, *e)).collect();
        d.call("GET", "/api/sync/v1/catalog", token, None, &known)
            .await
    }

    fn etag(res: &Response) -> String {
        res.headers()[header::ETAG].to_str().unwrap().to_string()
    }

    // Bugs caught: 0, False positives: 0
    #[tokio::test]
    async fn a_syncing_device_reads_the_albums_with_their_tracks_and_covers() {
        let d = Daemon::new("catalog");
        let (_, token) = d.device(Scope::Sync);
        let catalog: Value = body(ask(&d, &token, None).await).await;
        assert_eq!(
            catalog["appearance"]["sorts"][3],
            json!({ "id": "added", "label": "Recently added" })
        );
        assert_eq!(
            catalog["appearance"]["filters"][3],
            json!({ "id": "attention", "label": "Needs attention" })
        );
        let albums = catalog["albums"].as_array().unwrap();
        let titles = |album: &Value| -> Vec<String> {
            let tracks = album["tracks"].as_array().unwrap().iter();
            tracks
                .map(|t| t["title"].as_str().unwrap().into())
                .collect()
        };
        assert_eq!(albums.len(), 2);
        assert_eq!(albums[0]["title"], "Album One");
        assert_eq!(albums[0]["filter_values"]["album_artist"], json!(["A"]));
        assert_eq!(titles(&albums[0]), ["One", "Two"]);

        let cover = format!("/api/albums/{}/cover", albums[0]["id"].as_str().unwrap());
        let res = d.call("GET", &cover, &token, None, &[]).await;
        assert_eq!(res.status(), StatusCode::OK);
        for closed in [format!("{cover}/full"), cover.replace("/cover", "")] {
            let res = d.call("GET", &closed, &token, None, &[]).await;
            assert_eq!(res.status(), StatusCode::FORBIDDEN, "{closed}");
        }

        // Hidden tracks aren't synced, and aren't listed.
        let mut setup = d.state.lib.library_setup().unwrap();
        setup.rules.hide_tracks = HideTracks {
            enabled: true,
            patterns: vec!["two".into()],
        };
        d.state.lib.set_library_setup(setup).unwrap();
        let catalog: Value = body(ask(&d, &token, None).await).await;
        assert_eq!(titles(&catalog["albums"][0]), ["One"]);
    }

    // Bugs caught: 0, False positives: 0
    #[tokio::test]
    async fn the_etag_follows_the_library_its_art_and_the_settings() {
        let d = Daemon::new("catalog-etag");
        let (_, token) = d.device(Scope::Sync);
        let mut known = etag(&ask(&d, &token, None).await);
        let edits: [&dyn Fn(); 4] = [
            &|| {
                let track = d.library.join("Artist B/Album Two/01 - Three.flac");
                write_track(&track, &tags("Renamed", "B", "Album Two", 1), 70_001);
                d.scan();
            },
            &|| {
                let albums = d.state.lib.cover_versions().unwrap();
                let album = albums.keys().next().unwrap();
                let detail = d.state.lib.album(album).unwrap().unwrap();
                let color = detail.album.color.unwrap();
                d.state.lib.set_cover_version(album, "new", &color).unwrap();
            },
            &|| {
                let mut setup = d.state.lib.appearance().unwrap();
                setup.filter_tags = vec!["label".into()];
                d.state.lib.set_appearance(setup).unwrap();
            },
            &|| {
                let mut setup = d.state.lib.library_setup().unwrap();
                setup.rules.art.required = true;
                d.state.lib.set_library_setup(setup).unwrap();
            },
        ];
        for (i, edit) in edits.iter().enumerate() {
            let same = ask(&d, &token, Some(&known)).await;
            assert_eq!(same.status(), StatusCode::NOT_MODIFIED, "before edit {i}");
            edit();
            let res = ask(&d, &token, Some(&known)).await;
            assert_eq!(res.status(), StatusCode::OK, "after edit {i}");
            known = etag(&res);
        }
    }

    // Bugs caught: 0, False positives: 0
    #[tokio::test]
    async fn two_editions_of_an_album_keep_their_order() {
        let d = Daemon::new("catalog-editions");
        let (_, token) = d.device(Scope::Sync);
        for (edition, len) in [("First", 70_002), ("Second", 70_003)] {
            let track = d.library.join(edition).join("01 - Same.flac");
            write_track(&track, &tags("Same", "B", "Same Album", 1), len);
        }
        d.scan();
        let known = etag(&ask(&d, &token, None).await);
        for _ in 0..12 {
            let same = ask(&d, &token, Some(&known)).await;
            assert_eq!(same.status(), StatusCode::NOT_MODIFIED);
        }
    }

    // A device would take an empty catalog for an emptied Library.
    // Bugs caught: 0, False positives: 0
    #[tokio::test]
    async fn a_library_thats_away_has_no_catalog() {
        let d = Daemon::new("catalog-away");
        let (_, token) = d.device(Scope::Sync);
        std::fs::rename(&d.library, d.dir.join("elsewhere")).unwrap();
        let res = ask(&d, &token, None).await;
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
    }
}
