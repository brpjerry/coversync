//! The coversync desktop app, apart from its window and web view: the
//! settings ([`config`]), the servers and a proxy for each ([`shell`]), how a
//! launch picks a server ([`launch`]), where its tokens are kept
//! ([`tokens`]), which tracks play from this computer's own copy
//! ([`local`]), and background sync as the app and the sync agent share it
//! ([`sync`]).
//!
//! It is in the repository's workspace, unlike the app itself
//! (`apps/desktop-linux`), so it builds and is tested without Qt.

use std::path::PathBuf;

pub mod config;
pub mod launch;
pub mod local;
pub mod shell;
pub mod sync;
pub mod tokens;

/// The app's ID: what its settings folder is called and whose its tokens
/// are in the keychain. The sync agent (`coversync`) uses both, so the app
/// and the agent are one device on a server.
pub const APP_ID: &str = "io.github.brpjerry.coversync";

/// The app's folder in `$<var>` if that's an absolute path, or else in
/// `fallback` under the home folder, as the XDG base directory specification
/// has it.
pub fn app_dir(var: &str, fallback: &str) -> PathBuf {
    app_dir_from(var, fallback, |var| std::env::var(var).ok())
}

fn app_dir_from(var: &str, fallback: &str, get: impl Fn(&str) -> Option<String>) -> PathBuf {
    get(var)
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .unwrap_or_else(|| PathBuf::from(get("HOME").unwrap_or_default()).join(fallback))
        .join(APP_ID)
}

/// The settings and cookies (`~/.config/io.github.brpjerry.coversync`).
pub fn config_dir() -> PathBuf {
    app_dir("XDG_CONFIG_HOME", ".config")
}

pub use config::Store;
pub use coversync_proxy::PairLink;
pub use launch::{SERVER_ENV, log_filter, server_arg};
pub use shell::{Pairing, Probe, Problem, Shell};

#[cfg(test)]
mod tests {
    use super::*;

    // Bugs caught: 0, False positives: 0
    #[test]
    fn the_apps_folders_follow_the_xdg_variables_or_else_the_home_folder() {
        for (set, folder) in [
            (
                Some("/elsewhere"),
                "/elsewhere/io.github.brpjerry.coversync",
            ),
            (None, "/home/a/.config/io.github.brpjerry.coversync"),
            // Ignored, as the specification says.
            (
                Some("relative"),
                "/home/a/.config/io.github.brpjerry.coversync",
            ),
            (Some(""), "/home/a/.config/io.github.brpjerry.coversync"),
        ] {
            let get = |var: &str| match var {
                "HOME" => Some("/home/a".to_owned()),
                _ => set.map(str::to_owned),
            };
            let dir = app_dir_from("XDG_CONFIG_HOME", ".config", get);
            assert_eq!(dir, PathBuf::from(folder));
        }
    }
}
