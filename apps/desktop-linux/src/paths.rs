//! Where the app keeps its files, by the XDG base directory rules.

use std::path::PathBuf;

use coversync_desktop_core::app_dir;

/// The web view's data: local storage and the like
/// (`~/.local/share/io.github.brpjerry.coversync/webengine`).
pub fn storage_dir() -> PathBuf {
    app_dir("XDG_DATA_HOME", ".local/share").join("webengine")
}

/// The web view's HTTP cache
/// (`~/.cache/io.github.brpjerry.coversync/webengine`).
pub fn cache_dir() -> PathBuf {
    app_dir("XDG_CACHE_HOME", ".cache").join("webengine")
}
