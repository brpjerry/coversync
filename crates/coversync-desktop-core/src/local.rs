//! Which of a server's tracks this computer holds a copy of, so the app
//! can play them from its own disk
//! ([`coversync_proxy::LocalFiles`]).
//!
//! The server knows what each device holds: its inventory
//! (`GET /api/sync/v1/inventory`) names, for every file the device has, the
//! track it is. That can be an older version of it, which plays until the
//! next sync brings the current one. The app asks for the inventory as this
//! computer's device, keeps the list for a while, and looks a track up in
//! it when the UI wants its audio. A track is played from the copy only
//! when the file is where the inventory says, in the sync folder itself,
//! with the size the server has for it. Whatever isn't, is streamed from
//! the server as always.
//!
//! Only while sync is on, for the server it's set up with: with sync off,
//! the app is as it was without a copy.

use std::collections::HashMap;
use std::fs::File;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use coversync_proxy::{Asker, LocalFile, LocalFiles};
use serde::Deserialize;

use crate::sync::{Config, Service, same_server};

/// How long a list of what's held is used before the server is asked
/// again. A track synced since then is streamed until it shows up.
const FRESH: Duration = Duration::from_secs(300);
/// How soon the server is asked again after it couldn't be.
const RETRY: Duration = Duration::from_secs(30);

/// A file as the inventory lists it. Lines this build doesn't know are
/// skipped.
#[derive(Deserialize)]
struct Line {
    path: Option<String>,
    size: Option<u64>,
    /// The track the file is, if it's one.
    track: Option<i64>,
    /// On the last line: where the next page starts, if there is one.
    next: Option<String>,
}

/// What's held, as last heard.
struct Held {
    /// The server it's of ([`crate::sync::server_url`]'s form).
    server: String,
    /// The sync folder, with links resolved.
    root: PathBuf,
    /// Each track's path in the folder, and its size.
    tracks: HashMap<i64, (String, u64)>,
}

impl Held {
    /// The file of `server`'s track `id`, if this is that server's list and
    /// the folder has it.
    fn file(&self, server: &str, id: i64) -> Option<LocalFile> {
        if self.server != server {
            return None;
        }
        let (path, size) = self.tracks.get(&id)?;
        Some(LocalFile {
            content_type: content_type(path)?,
            file: open(&self.root, path, *size)?,
            len: *size,
        })
    }
}

/// What's known of the copy, and whether the server is being asked.
#[derive(Default)]
struct State {
    /// None: sync isn't on for the server, or nothing is known yet.
    held: Option<Arc<Held>>,
    /// When the server is to be asked again.
    again: Option<Instant>,
    asking: bool,
}

/// This computer's copy of the Library, as the proxy sees it.
pub struct Local {
    /// The sync settings ([`crate::sync::file`]).
    file: PathBuf,
    service: Arc<dyn Service>,
    state: Arc<Mutex<State>>,
}

impl Local {
    pub fn new(file: PathBuf, service: Arc<dyn Service>) -> Self {
        Self {
            file,
            service,
            state: Arc::default(),
        }
    }

    /// The sync settings changed (sync turned on or off, another folder):
    /// what's known is dropped, and asked for afresh.
    pub fn forget(&self) {
        let mut state = self.state.lock().expect("local lock");
        state.held = None;
        state.again = None;
    }

    /// The folder and the list for `server`, if sync is on for it. Blocks
    /// while it asks the server.
    async fn ask(file: PathBuf, service: Arc<dyn Service>, asker: Asker) -> Result<Held, String> {
        let server = asker.server().url();
        let settings = tokio::task::spawn_blocking(move || {
            // An agent that goes by other settings than this app's keeps
            // a copy this app knows nothing of.
            if !service.reads().is(&file) {
                return Err("sync agent uses a different settings file".to_owned());
            }
            let config = Config::load(&file)?;
            let on = service.state().enabled;
            Ok::<_, String>((config, on))
        })
        .await
        .map_err(|e| e.to_string())??;
        let (config, on) = settings;
        let root = match (on, config.server.as_deref(), config.root) {
            (true, Some(with), Some(root)) if same_server(with, &server) => root,
            _ => return Err("sync is not enabled for this server".to_owned()),
        };
        let root = std::fs::canonicalize(&root)
            .map_err(|e| format!("sync folder {} not found: {e}", root.display()))?;
        let mut tracks = HashMap::new();
        let mut after = None;
        loop {
            let page = asker.get(&page_path(after.as_deref())).await?;
            after = read_page(&page, &mut tracks);
            if after.is_none() {
                tracing::debug!("found {} synced tracks for {server}", tracks.len());
                return Ok(Held {
                    server,
                    root,
                    tracks,
                });
            }
        }
    }
}

/// Where a page of the inventory is asked for: the first, or the one after
/// the cursor the last page gave (a path in the folder, so anything a file
/// name can hold).
fn page_path(after: Option<&str>) -> String {
    match after {
        None => "/api/sync/v1/inventory".to_owned(),
        Some(after) => {
            let after: String = url::form_urlencoded::byte_serialize(after.as_bytes()).collect();
            format!("/api/sync/v1/inventory?after={after}")
        }
    }
}

/// Takes a page's tracks into `tracks`, and returns the cursor for the
/// next page, if there is one.
fn read_page(page: &[u8], tracks: &mut HashMap<i64, (String, u64)>) -> Option<String> {
    let mut next = None;
    for line in page.split(|&b| b == b'\n').filter(|line| !line.is_empty()) {
        let Ok(line) = serde_json::from_slice::<Line>(line) else {
            continue;
        };
        if let (Some(path), Some(size), Some(track)) = (line.path, line.size, line.track) {
            tracks.insert(track, (path, size));
        }
        next = next.or(line.next);
    }
    next
}

/// The type the server sends a file of this name as: only audio the copy is
/// known to be played from. Anything else is left to the server.
fn content_type(path: &str) -> Option<&'static str> {
    let extension = Path::new(path).extension()?.to_str()?.to_ascii_lowercase();
    Some(match extension.as_str() {
        "flac" => "audio/flac",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "ogg" | "oga" | "opus" => "audio/ogg",
        "wav" => "audio/wav",
        _ => return None,
    })
}

/// Opens the copy's file at `path` (the server's, relative, with `/`), if
/// it is in `root` itself and `size` long.
fn open(root: &Path, path: &str, size: u64) -> Option<File> {
    let relative = Path::new(path);
    // Names only: nothing that leads up or away.
    if !relative
        .components()
        .all(|part| matches!(part, Component::Normal(_)))
    {
        return None;
    }
    // Through no link out of the folder: the file's real place is in it.
    let real = std::fs::canonicalize(root.join(relative)).ok()?;
    if !real.starts_with(root) {
        return None;
    }
    let file = File::open(&real).ok()?;
    let meta = file.metadata().ok()?;
    (meta.is_file() && meta.len() == size).then_some(file)
}

impl LocalFiles for Local {
    fn track(&self, id: i64, ask: &Asker) -> Option<LocalFile> {
        // Only as a device: without a token (signed in by password, or the
        // token just refused and removed) the server has no copy of this
        // computer's to speak of, and none is played from.
        ask.server().authorization()?;
        let held = {
            let mut state = self.state.lock().expect("local lock");
            if !state.asking && state.again.is_none_or(|at| at <= Instant::now()) {
                state.asking = true;
                let answer = Local::ask(self.file.clone(), self.service.clone(), ask.clone());
                let shared = self.state.clone();
                tokio::spawn(async move {
                    let answer = answer.await;
                    if let Err(why) = &answer {
                        tracing::debug!("skipping local playback: {why}");
                    }
                    let mut state = shared.lock().expect("local lock");
                    state.asking = false;
                    state.again = Some(Instant::now() + if answer.is_ok() { FRESH } else { RETRY });
                    state.held = answer.ok().map(Arc::new);
                });
            }
            state.held.clone()?
        };
        held.file(&ask.server().url(), id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Bugs caught: 0, False positives: 0
    #[test]
    fn only_a_file_in_the_folder_itself_with_the_right_size_is_opened() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().canonicalize().unwrap();
        let root = dir.join("music");
        std::fs::create_dir_all(root.join("Artist/Album")).unwrap();
        std::fs::write(root.join("Artist/Album/01.flac"), b"twelve bytes").unwrap();
        std::fs::write(dir.join("secret.flac"), b"twelve bytes").unwrap();

        assert!(open(&root, "Artist/Album/01.flac", 12).is_some());
        // Another size: the file isn't the one the server means.
        assert!(open(&root, "Artist/Album/01.flac", 11).is_none());
        assert!(open(&root, "Artist/Album/02.flac", 12).is_none());
        assert!(open(&root, "Artist/Album", 0).is_none(), "a folder");
        // Nothing that leads out of the folder, by name or by link.
        assert!(open(&root, "../secret.flac", 12).is_none());
        assert!(open(&root, "Artist/../../secret.flac", 12).is_none());
        assert!(open(&root, dir.join("secret.flac").to_str().unwrap(), 12).is_none());
        std::os::unix::fs::symlink(dir.join("secret.flac"), root.join("link.flac")).unwrap();
        assert!(open(&root, "link.flac", 12).is_none());
        std::os::unix::fs::symlink(&dir, root.join("up")).unwrap();
        assert!(open(&root, "up/secret.flac", 12).is_none());
        // A link that stays inside is the folder's own business.
        std::os::unix::fs::symlink(root.join("Artist"), root.join("Same")).unwrap();
        assert!(open(&root, "Same/Album/01.flac", 12).is_some());
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn another_servers_list_isnt_used() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("01.flac"), b"twelve bytes").unwrap();
        let held = Held {
            server: "https://a/".into(),
            root: dir.path().canonicalize().unwrap(),
            tracks: HashMap::from([(7, ("01.flac".into(), 12))]),
        };
        assert!(held.file("https://a/", 7).is_some());
        assert!(held.file("https://b/", 7).is_none());
        assert!(held.file("https://a/", 8).is_none());
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn the_inventory_is_read_a_page_at_a_time_whatever_its_paths_hold() {
        assert_eq!(page_path(None), "/api/sync/v1/inventory");
        // The cursor is a path: spaces, other scripts and what a URL
        // means something by all go as the path's own bytes.
        assert_eq!(
            page_path(Some("Björk & Co/100% Hits? #1/01 A+B=C.flac")),
            "/api/sync/v1/inventory?after=Bj%C3%B6rk+%26+Co%2F100%25+Hits%3F+%231%2F01+A%2BB%3DC.flac"
        );
        let mut tracks = HashMap::new();
        let page = br#"{"path":"A/1.flac","hash":"h1","size":10,"track":-5,"album":"x"}
{"path":"A/cover.jpg","hash":"h2","size":3}
{"path":"A/2.flac","hash":"h3","size":20}
not json at all
{"next":"A/2.flac"}
"#;
        // Only files that are tracks count; a line this build can't read is
        // passed over.
        assert_eq!(read_page(page, &mut tracks).as_deref(), Some("A/2.flac"));
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[&-5], ("A/1.flac".to_owned(), 10));
        // The last page says so by naming no next.
        let last = br#"{"path":"B/1.flac","hash":"h4","size":7,"track":-6}
{"next":null}
"#;
        assert_eq!(read_page(last, &mut tracks), None);
        assert_eq!(tracks.len(), 2);
        assert_eq!(read_page(b"{}\n", &mut tracks), None);
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn only_audio_is_played_from_the_copy() {
        assert_eq!(content_type("A/B/01 - One.flac"), Some("audio/flac"));
        assert_eq!(content_type("A/B/01.MP3"), Some("audio/mpeg"));
        assert_eq!(content_type("A/B/01.opus"), Some("audio/ogg"));
        assert_eq!(content_type("A/B/cover.jpg"), None);
        assert_eq!(content_type("A/B/flac"), None);
    }
}
