//! What coversyncd is built on: indexing the Inbox and the Library, tags, art,
//! MusicBrainz lookups, imports, and the settings and paths devices sync with.

pub mod appearance;
pub mod art;
pub mod autofill;
#[cfg(feature = "server")]
pub mod cover;
pub mod db;
pub mod hashes;
pub mod hide;
#[cfg(feature = "server")]
pub mod identify;
#[cfg(feature = "server")]
pub mod import;
pub mod inbox;
pub mod incomplete;
#[cfg(unix)]
pub mod kept;
#[cfg(feature = "server")]
pub mod lookups;
pub mod model;
#[cfg(feature = "server")]
pub mod musicbrainz;
// Linux: ffmpeg opens the file it's handed through /dev/stdin.
#[cfg(all(feature = "server", target_os = "linux"))]
pub mod opus;
// Linux: it renames with RENAME_NOREPLACE, and coversyncd runs there.
#[cfg(all(feature = "server", target_os = "linux"))]
pub mod relocate;
#[cfg(feature = "server")]
pub mod romanize;
pub mod rules;
pub mod scan;
pub mod split;
pub mod substitute;
pub mod sync;
pub mod tags;
pub mod template;
#[cfg(feature = "server")]
pub mod transcode;
// It moves links as links, with Unix's calls.
#[cfg(all(feature = "server", unix))]
pub mod trash;
mod unread;
#[cfg(feature = "server")]
pub mod upload;

pub use db::Library;
pub use inbox::{HiddenStats, InboxSetup, IngestMode};
#[cfg(feature = "server")]
pub use lookups::LookupCache;
pub use model::{
    Album, AlbumDetail, Collection, LibraryVersion, Save, ScanProgress, TagCoverage, Track,
};
pub use rules::LibrarySetup;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("database: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("tags: {0}")]
    Tags(String),
    #[cfg(feature = "server")]
    #[error("image: {0}")]
    Image(#[from] image::ImageError),
    #[error("not found")]
    NotFound,
    #[error("{0}")]
    Invalid(String),
    /// A web service (AcoustID, MusicBrainz) failed or couldn't be reached.
    #[error("{0}")]
    Remote(String),
    /// A folder coversyncd can't write to.
    #[error("{0}")]
    ReadOnly(String),
    /// Not enough free space on the disk.
    #[error("{0}")]
    NoSpace(String),
    /// Not possible in the state things are in, such as finishing an upload
    /// before all of it has arrived.
    #[error("{0}")]
    Conflict(String),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Seconds since the Unix epoch.
pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// 32 random hex digits.
#[cfg(feature = "server")]
pub fn random_id() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("the OS random number generator works");
    hex(&bytes)
}

#[cfg(test)]
#[path = "../tests/common/mod.rs"]
mod samples;
