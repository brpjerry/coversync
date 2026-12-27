//! Where the app keeps its files, by the XDG base directory rules.

use std::env;
use std::path::PathBuf;

use coversync_desktop_core::app_dir;

/// The web view's data: local storage and the like
/// (`~/.local/share/io.github.brpjerry.coversync/webengine`). The builds on
/// WebKitGTK kept theirs in the folder above, in WebKit's own format, which
/// Qt WebEngine can't read: a server's settings in local storage start anew.
pub fn storage_dir() -> PathBuf {
    app_dir("XDG_DATA_HOME", ".local/share").join("webengine")
}

/// The web view's HTTP cache
/// (`~/.cache/io.github.brpjerry.coversync/webengine`).
pub fn cache_dir() -> PathBuf {
    app_dir("XDG_CACHE_HOME", ".cache").join("webengine")
}

/// The session's runtime folder (`$XDG_RUNTIME_DIR`), which only the user
/// can reach; none if the session has none. There is no falling back to
/// the temporary folder, which everyone shares.
pub fn runtime_dir() -> Option<PathBuf> {
    runtime_from(|var| env::var(var).ok())
}

fn runtime_from(get: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    get("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_is_a_runtime_folder_only_where_the_session_names_one() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |var: &str| {
                pairs
                    .iter()
                    .find(|(name, _)| *name == var)
                    .map(|(_, value)| value.to_string())
            }
        };
        assert_eq!(
            runtime_from(env(&[("XDG_RUNTIME_DIR", "/run/user/1000")])),
            Some(PathBuf::from("/run/user/1000"))
        );
        // Not the temporary folder, where another user could wait at the
        // socket's name.
        assert_eq!(runtime_from(env(&[("TMPDIR", "/tmp")])), None);
        assert_eq!(runtime_from(env(&[("XDG_RUNTIME_DIR", "run")])), None);
    }
}
