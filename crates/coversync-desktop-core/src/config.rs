//! The app's settings, in `config.json` in the app's config directory
//! (`~/.config/io.github.brpjerry.coversync/` on Linux), and the lock that
//! keeps a second process off them ([`lock`]).

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use coversync_proxy::write_whole;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// The server's URL, as the fallback page last saved it.
    pub server: Option<String>,
    /// The last proxy port used for each server URL, preferred on the next
    /// run to keep the webview's cache and local storage.
    pub ports: BTreeMap<String, u16>,
    /// The servers this computer is paired with, by URL: what each calls
    /// it. The tokens themselves are in the keychain, never here.
    pub paired: BTreeMap<String, Device>,
    /// The theme last picked in a server's UI, by its name there.
    pub theme: Option<String>,
}

/// This computer, as a server it's paired with lists it among its devices.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    /// The server's number for it.
    pub id: i64,
    /// The name it was given in Add device.
    pub name: String,
}

impl Config {
    /// Forgets `url`'s server: it's no longer the saved one or paired, and
    /// has no port.
    pub fn forget(&mut self, url: &str) {
        if self.server.as_deref() == Some(url) {
            self.server = None;
        }
        self.paired.remove(url);
        self.ports.remove(url);
    }
}

pub struct Store {
    path: PathBuf,
    current: Mutex<Config>,
}

impl Store {
    /// Reads `config.json` in `dir`. A missing or unreadable file gives the
    /// defaults.
    pub fn open(dir: PathBuf) -> Self {
        let path = dir.join("config.json");
        let current = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|err| {
                tracing::warn!("ignoring {}: {err}", path.display());
                Config::default()
            }),
            Err(err) => {
                if err.kind() != io::ErrorKind::NotFound {
                    tracing::warn!("couldn't read {}: {err}", path.display());
                }
                Config::default()
            }
        };
        Self {
            path,
            current: Mutex::new(current),
        }
    }

    pub fn get(&self) -> Config {
        self.current.lock().expect("config lock").clone()
    }

    /// Changes the settings and writes them out, replacing the file whole.
    pub fn update<T>(&self, change: impl FnOnce(&mut Config) -> T) -> io::Result<T> {
        let mut current = self.current.lock().expect("config lock");
        let out = change(&mut current);
        let json = serde_json::to_vec_pretty(&*current).map_err(io::Error::other)?;
        write_whole(&self.path, &json)?;
        Ok(out)
    }
}

/// Locks the settings folder `dir` for as long as the file is kept open, so
/// that one process at a time writes `config.json` and `cookies.json`. None if
/// another one has the lock. The system lets go of it when a process ends,
/// however it ends.
pub fn lock(dir: &Path) -> Result<Option<File>, String> {
    let failed =
        |err: io::Error| format!("Can't use the settings folder {}: {err}.", dir.display());
    fs::create_dir_all(dir).map_err(failed)?;
    let mut options = File::options();
    options.create(true).truncate(false).write(true);
    let file = options.open(dir.join("lock")).map_err(failed)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(err)) => Err(failed(err)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Bugs caught: 0, False positives: 0
    #[test]
    fn settings_from_version_0_2_3_still_load() {
        let dir = tempfile::tempdir().unwrap();
        let json = r#"{
            "version": 1,
            "server": "http://a/",
            "ports": {"http://a/": 4000},
            "recent": ["http://a/"],
            "retired": [4001],
            "paired": {"http://a/": {"id": 7, "name": "Laptop"}}
        }"#;
        fs::write(dir.path().join("config.json"), json).unwrap();
        let config = Store::open(dir.path().into()).get();
        assert_eq!(config.server.as_deref(), Some("http://a/"));
        assert_eq!(config.ports["http://a/"], 4000);
        assert_eq!(config.paired["http://a/"].name, "Laptop");
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn one_process_holds_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        let settings = dir.path().join("new");
        let first = lock(&settings).unwrap().unwrap();
        assert!(lock(&settings).unwrap().is_none());
        drop(first);
        assert!(lock(&settings).unwrap().is_some());

        // A folder that can't be used is named.
        fs::write(dir.path().join("file"), b"").unwrap();
        let blocked = dir.path().join("file/settings");
        let why = lock(&blocked).unwrap_err();
        assert!(why.contains(blocked.to_str().unwrap()), "{why}");
    }
}
