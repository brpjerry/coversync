//! Background sync on this computer, as the app and the sync agent
//! (`coversync run`, in `coversync-cli`) share it.
//!
//! What's kept here is which server the computer syncs with and the folder
//! the copy is in. They are in `sync.json`, in the app's settings folder
//! ([`Config`]), where the app's settings page writes them and `coversync
//! setup` does without the app. The folder is never sent to the server: it
//! knows what a device holds, not where.
//!
//! The agent runs as a systemd user service ([`Service`]), which the app
//! turns on and off; its line of status is what the settings page shows.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use coversync_proxy::Upstream;
pub use coversync_proxy::write_whole;
use serde::{Deserialize, Serialize};

use crate::{Problem, app_dir, config_dir};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// The server's address, as [`Upstream::url`] writes it: what the
    /// keychain files this computer's token under.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    /// The folder the copy of the Library is in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root: Option<PathBuf>,
    /// The token file that version 0.2.3 and older could use in place of the
    /// keychain, if the settings still name one. Saving drops it.
    #[serde(skip_serializing)]
    pub token_file: Option<String>,
}

impl Config {
    /// The settings in `file`; none at all if there's no such file.
    pub fn load(file: &Path) -> Result<Self, String> {
        let mut config: Self = match fs::read(file) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| format!("Can't read {}: {e}.", file.display()))?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(format!("Can't read {}: {e}.", file.display())),
        };
        // It may have been typed in by hand. One that isn't an address stays
        // as it is, to be seen.
        config.server = config
            .server
            .map(|server| server_url(&server).unwrap_or(server));
        Ok(config)
    }

    /// Writes the settings to `file`, whole or not at all.
    pub fn save(&self, file: &Path) -> Result<(), String> {
        let mut text = serde_json::to_vec_pretty(self)
            .map_err(|e| format!("Can't write {}: {e}.", file.display()))?;
        text.push(b'\n');
        write_whole(file, &text).map_err(|e| format!("Can't write {}: {e}.", file.display()))
    }
}

/// A server's address as it's kept, and as the keychain knows it.
pub fn server_url(input: &str) -> Result<String, String> {
    Upstream::parse(input)
        .map(|upstream| upstream.url())
        .map_err(|e| e.to_string())
}

/// A path to keep in the settings, made absolute.
pub fn path(input: &Path) -> Result<PathBuf, String> {
    std::path::absolute(input).map_err(|e| format!("Invalid path {}: {e}.", input.display()))
}

/// A folder to sync into, as an absolute path. It has to be there already:
/// a folder made here by mistake (a disk that isn't mounted) would get the
/// whole Library.
pub fn folder(input: &Path) -> Result<PathBuf, String> {
    let path = path(input)?;
    match fs::metadata(&path) {
        Ok(meta) if meta.is_dir() => Ok(path),
        Ok(_) => Err(format!("{} isn't a folder.", path.display())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Err(format!(
            "Folder {} doesn't exist. Create it first.",
            path.display()
        )),
        Err(e) => Err(format!("Can't use {}: {e}.", path.display())),
    }
}

/// The settings file, in the app's settings folder
/// (`~/.config/io.github.brpjerry.coversync/sync.json`).
pub fn file() -> PathBuf {
    config_dir().join("sync.json")
}

/// What the agent remembers between runs
/// (`~/.local/state/io.github.brpjerry.coversync/sync-state.json`).
pub fn state_file() -> PathBuf {
    app_dir("XDG_STATE_HOME", ".local/state").join("sync-state.json")
}

/// The agent's systemd user unit.
pub const UNIT: &str = "coversync-agent.service";
/// The agent's exit status when this computer isn't paired with the server
/// (any more): the unit doesn't start it again.
pub const EXIT_UNPAIRED: u8 = 3;

/// How the agent's service is.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ServiceState {
    /// Whether the unit is there at all (the `coversync-agent` package).
    pub installed: bool,
    /// Started with the session.
    pub enabled: bool,
    /// Running now.
    pub active: bool,
    /// What the agent last said it was doing.
    pub status: String,
    /// The status it ended with, if it ended by itself: see
    /// [`EXIT_UNPAIRED`].
    pub exit: Option<u8>,
}

/// The agent as a service: what the settings page turns on and off.
pub trait Service: Send + Sync {
    fn state(&self) -> ServiceState;
    /// Turns the agent on (started now, and with every session) or off.
    fn turn(&self, on: bool) -> Result<(), String>;
    /// Starts a running agent again, to take up new settings. One that
    /// isn't running stays off.
    fn restart(&self) -> Result<(), String>;
}

/// The agent's systemd user unit, through `systemctl --user`.
pub struct Systemd;

fn systemctl(args: &[&str]) -> Result<String, String> {
    let output = Command::new("systemctl")
        .arg("--user")
        .args(args)
        .output()
        .map_err(|e| format!("Failed to run systemctl: {e}."))?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    let said = String::from_utf8_lossy(&output.stderr);
    let said = said.trim();
    Err(if said.is_empty() {
        format!("systemctl {} failed.", args.join(" "))
    } else {
        said.to_owned()
    })
}

/// Reads `systemctl show`'s `Name=value` lines.
fn read_state(shown: &str) -> ServiceState {
    let value = |name: &str| {
        shown
            .lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix('='))
            .unwrap_or_default()
    };
    let active = matches!(value("ActiveState"), "active" | "activating" | "reloading");
    ServiceState {
        installed: value("LoadState") == "loaded",
        enabled: matches!(value("UnitFileState"), "enabled" | "enabled-runtime"),
        active,
        status: value("StatusText").to_owned(),
        // The last run's, which says nothing while one is under way.
        exit: (value("ActiveState") == "failed")
            .then(|| value("ExecMainStatus").parse().ok())
            .flatten(),
    }
}

impl Service for Systemd {
    fn state(&self) -> ServiceState {
        let properties = [
            "show",
            UNIT,
            "-p",
            "LoadState",
            "-p",
            "UnitFileState",
            "-p",
            "ActiveState",
            "-p",
            "StatusText",
            "-p",
            "ExecMainStatus",
        ];
        systemctl(&properties)
            .map(|shown| read_state(&shown))
            .unwrap_or_default()
    }

    fn turn(&self, on: bool) -> Result<(), String> {
        if on {
            // One that gave up (it wasn't paired) is given another go.
            let _ = systemctl(&["reset-failed", UNIT]);
            systemctl(&["enable", "--now", UNIT]).map(|_| ())
        } else {
            systemctl(&["disable", "--now", UNIT]).map(|_| ())
        }
    }

    fn restart(&self) -> Result<(), String> {
        systemctl(&["try-restart", UNIT]).map(|_| ())
    }
}

/// What the app's settings page shows of sync.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Overview {
    /// Whether the agent is installed at all.
    pub installed: bool,
    /// The server the window shows; none on the fallback page.
    pub server: Option<String>,
    /// Whether this computer is paired with that server: the agent syncs
    /// as the app's device.
    pub paired: bool,
    /// The server sync is set up with, which may be another one.
    pub syncs_with: Option<String>,
    /// The folder the copy is in. Only ever shown on this computer.
    pub folder: Option<String>,
    /// Whether sync is on: the agent starts with the session.
    pub on: bool,
    /// Whether the agent is running now.
    pub running: bool,
    /// What the agent last said it was doing.
    pub status: String,
    /// The agent ended because the server no longer takes this computer's
    /// token.
    pub unpaired: bool,
}

/// Sync as the app's settings page works it: the settings file and the
/// agent's service.
pub struct Panel {
    file: PathBuf,
    service: std::sync::Arc<dyn Service>,
}

impl Panel {
    pub fn new(file: PathBuf, service: std::sync::Arc<dyn Service>) -> Self {
        Self { file, service }
    }

    /// What to show, for a window showing `server` (as [`server_url`]
    /// writes it) that this computer is, or isn't, `paired` with.
    pub fn overview(&self, server: Option<&str>, paired: bool) -> Result<Overview, Problem> {
        let config = self.config()?;
        let state = self.service.state();
        Ok(Overview {
            installed: state.installed,
            server: server.map(str::to_owned),
            paired,
            syncs_with: config.server,
            folder: config.root.map(|root| root.display().to_string()),
            on: state.enabled,
            running: state.active,
            unpaired: state.exit == Some(EXIT_UNPAIRED),
            status: state.status,
        })
    }

    /// Turns sync on, with the server the window shows, or off.
    pub fn turn(&self, on: bool, server: Option<&str>, paired: bool) -> Result<(), Problem> {
        let cant = |why: &str| Problem::new("Can't enable sync", why);
        if !on {
            return self
                .service
                .turn(false)
                .map_err(|why| Problem::new("Couldn't disable sync", why));
        }
        let state = self.service.state();
        if !state.installed {
            return Err(cant(
                "The sync agent isn't installed (install the coversync-agent package).",
            ));
        }
        let mut config = self.config()?;
        let Some(server) = server else {
            return Err(cant("Connect to a server first."));
        };
        if !paired {
            return Err(cant(
                "This device isn't paired with the server. Pair it from Add device in the \
                 server's Sync setup.",
            ));
        }
        if config.root.is_none() {
            return Err(cant("Choose a sync folder first."));
        }
        if config.server.as_deref() != Some(server) || config.token_file.is_some() {
            config.server = Some(server.to_owned());
            self.save(&config)?;
        }
        let started = self.service.turn(true).and_then(|()| {
            // One already running read the settings before they changed.
            if state.active {
                self.service.restart()
            } else {
                Ok(())
            }
        });
        started.map_err(|why| Problem::new("Couldn't enable sync", why))
    }

    /// Sets the folder the copy is kept in. It has to exist. A running
    /// agent starts again to take it up; what's in the old folder stays.
    pub fn set_folder(&self, chosen: &Path) -> Result<(), Problem> {
        let root = folder(chosen).map_err(|why| Problem::new("Invalid sync folder", why))?;
        let mut config = self.config()?;
        if config.root.as_deref() != Some(root.as_path()) {
            config.root = Some(root);
            self.save(&config)?;
        }
        // Only an agent that's running has anything to take up, and only
        // one that's installed can be told. The same folder chosen again
        // still tells it: the last time may have got no further than the
        // settings.
        if !self.service.state().active {
            return Ok(());
        }
        self.service
            .restart()
            .map_err(|why| Problem::new("Couldn't restart sync agent", why))
    }

    fn config(&self) -> Result<Config, Problem> {
        Config::load(&self.file).map_err(|why| Problem::new("Couldn't read sync settings", why))
    }

    fn save(&self, config: &Config) -> Result<(), Problem> {
        config
            .save(&self.file)
            .map_err(|why| Problem::new("Couldn't save sync settings", why))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    /// A service that does as it's told, and remembers what that was.
    #[derive(Default)]
    struct Fake {
        state: Mutex<ServiceState>,
        calls: Mutex<Vec<&'static str>>,
        fails: Mutex<Option<String>>,
    }

    impl Fake {
        fn installed() -> Arc<Self> {
            let fake = Self::default();
            fake.state.lock().unwrap().installed = true;
            Arc::new(fake)
        }

        fn calls(&self) -> Vec<&'static str> {
            std::mem::take(&mut self.calls.lock().unwrap())
        }
    }

    impl Service for Fake {
        fn state(&self) -> ServiceState {
            self.state.lock().unwrap().clone()
        }

        fn turn(&self, on: bool) -> Result<(), String> {
            self.calls
                .lock()
                .unwrap()
                .push(if on { "on" } else { "off" });
            if let Some(why) = self.fails.lock().unwrap().clone() {
                return Err(why);
            }
            let mut state = self.state.lock().unwrap();
            state.enabled = on;
            state.active = on;
            Ok(())
        }

        fn restart(&self) -> Result<(), String> {
            self.calls.lock().unwrap().push("restart");
            match self.fails.lock().unwrap().clone() {
                Some(why) => Err(why),
                None => Ok(()),
            }
        }
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn sync_turns_on_only_once_theres_a_server_a_pairing_and_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let file = dir.join("sync.json");
        let service = Fake::installed();
        let panel = Panel::new(file.clone(), service.clone());
        let server = "https://music.example/";
        let why = |result: Result<(), Problem>| result.unwrap_err().message;

        assert!(why(panel.turn(true, None, false)).contains("Connect to a server"));
        assert!(why(panel.turn(true, Some(server), false)).contains("isn't paired"));
        assert!(why(panel.turn(true, Some(server), true)).contains("Choose a sync folder"));
        // Nothing was started, and nothing written, for any of those.
        assert!(service.calls().is_empty());
        assert!(!file.exists());

        let music = dir.join("music");
        assert!(
            panel.set_folder(&music).is_err(),
            "a folder that isn't there"
        );
        fs::create_dir(&music).unwrap();
        // With no agent running there's nobody to tell.
        panel.set_folder(&music).unwrap();
        assert!(service.calls().is_empty());

        panel.turn(true, Some(server), true).unwrap();
        assert_eq!(service.calls(), ["on"]);
        let overview = panel.overview(Some(server), true).unwrap();
        assert_eq!(
            overview,
            Overview {
                installed: true,
                server: Some(server.into()),
                paired: true,
                syncs_with: Some(server.into()),
                folder: Some(music.display().to_string()),
                on: true,
                running: true,
                status: String::new(),
                unpaired: false,
            }
        );
        // The file holds the server and the folder, and nothing else.
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(
            saved,
            serde_json::json!({ "server": server, "root": music })
        );

        // On for another server: the running agent starts again with it.
        let other = "https://other.example/";
        panel.turn(true, Some(other), true).unwrap();
        assert_eq!(service.calls(), ["on", "restart"]);
        assert_eq!(
            panel
                .overview(Some(server), true)
                .unwrap()
                .syncs_with
                .as_deref(),
            Some(other)
        );

        panel.turn(false, None, false).unwrap();
        assert_eq!(service.calls(), ["off"]);
        let overview = panel.overview(Some(server), true).unwrap();
        assert!(!overview.on && !overview.running);
        // Off keeps the folder and the server for next time.
        assert!(overview.folder.is_some() && overview.syncs_with.is_some());
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn a_folder_is_kept_whatever_the_agent_and_a_running_agent_is_told_until_it_hears() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let file = dir.join("sync.json");
        let (one, two) = (dir.join("one"), dir.join("two"));
        fs::create_dir_all(&one).unwrap();
        fs::create_dir_all(&two).unwrap();
        let folder_kept = || Config::load(&file).unwrap().root;

        // The agent isn't installed: the folder is kept all the same, and
        // nothing is asked of a service that isn't there.
        let missing = Arc::new(Fake::default());
        let panel = Panel::new(file.clone(), missing.clone());
        panel.set_folder(&one).unwrap();
        assert_eq!(folder_kept(), Some(one.clone()));
        assert!(missing.calls().is_empty());

        // Running: it's started again to take the folder up.
        let service = Fake::installed();
        service.turn(true).unwrap();
        service.calls();
        let panel = Panel::new(file.clone(), service.clone());
        panel.set_folder(&two).unwrap();
        assert_eq!(service.calls(), ["restart"]);

        // The restart fails: the folder is kept, and the failure said.
        *service.fails.lock().unwrap() = Some("Unit is busy.".into());
        let failed = panel.set_folder(&one).unwrap_err();
        assert_eq!(failed.message, "Unit is busy.");
        assert_eq!(folder_kept(), Some(one.clone()));
        assert_eq!(service.calls(), ["restart"]);
        // Choosing the same folder again tries the restart again: the
        // agent is still in the old one.
        *service.fails.lock().unwrap() = None;
        panel.set_folder(&one).unwrap();
        assert_eq!(service.calls(), ["restart"]);
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn a_token_file_isnt_a_pairing_and_goes_when_the_app_turns_sync_on() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sync.json");
        let server = "https://a.example/";
        // As version 0.2.3 wrote it.
        let old = serde_json::json!({
            "version": 1, "server": server, "root": dir.path(), "token_file": "/keys/a"
        });
        fs::write(&file, old.to_string()).unwrap();
        let panel = Panel::new(file.clone(), Fake::installed());
        assert!(!panel.overview(Some(server), false).unwrap().paired);
        let refused = panel.turn(true, Some(server), false).unwrap_err();
        assert!(refused.message.contains("isn't paired"), "{refused:?}");
        let kept = Config::load(&file).unwrap();
        assert_eq!(kept.token_file.as_deref(), Some("/keys/a"));

        panel.turn(true, Some(server), true).unwrap();
        let kept = Config::load(&file).unwrap();
        assert_eq!(kept.token_file, None);
        assert_eq!(kept.server.as_deref(), Some(server));
        assert_eq!(kept.root.as_deref(), Some(dir.path()));
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn sync_without_the_agent_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let service = Arc::new(Fake::default());
        let panel = Panel::new(dir.join("sync.json"), service.clone());
        let overview = panel.overview(Some("https://a/"), true).unwrap();
        assert!(!overview.installed && !overview.on);
        let refused = panel.turn(true, Some("https://a/"), true).unwrap_err();
        assert!(refused.message.contains("coversync-agent"), "{refused:?}");
        assert!(service.calls().is_empty());
        // What systemd says of a failure is passed on.
        let service = Fake::installed();
        *service.fails.lock().unwrap() = Some("Unit is masked.".into());
        let panel = Panel::new(dir.join("sync.json"), service);
        fs::create_dir_all(dir.join("music")).unwrap();
        panel.set_folder(&dir.join("music")).unwrap();
        let failed = panel.turn(true, Some("https://a/"), true).unwrap_err();
        assert_eq!(failed.message, "Unit is masked.");
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn an_agent_that_gave_up_on_its_token_is_told_apart() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let service = Fake::installed();
        {
            let mut state = service.state.lock().unwrap();
            state.enabled = true;
            state.exit = Some(EXIT_UNPAIRED);
            state.status = "The server no longer accepts this computer.".into();
        }
        let panel = Panel::new(dir.join("sync.json"), service);
        let overview = panel.overview(None, false).unwrap();
        assert!(overview.unpaired && overview.on && !overview.running);
        assert_eq!(
            overview.status,
            "The server no longer accepts this computer."
        );
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn the_services_state_is_read_from_systemctl() {
        let running = "LoadState=loaded\nActiveState=active\nUnitFileState=enabled\n\
                       StatusText=Syncing: 3 of 9 files, 0.1 of 0.4 GB, 80 MB/s.\nExecMainStatus=0\n";
        assert_eq!(
            read_state(running),
            ServiceState {
                installed: true,
                enabled: true,
                active: true,
                status: "Syncing: 3 of 9 files, 0.1 of 0.4 GB, 80 MB/s.".into(),
                exit: None,
            }
        );
        // Ended because the server refused the token: its status stays.
        let refused = "LoadState=loaded\nActiveState=failed\nUnitFileState=enabled\n\
                       StatusText=The server no longer accepts this computer.\nExecMainStatus=3\n";
        let state = read_state(refused);
        assert!(!state.active && state.enabled);
        assert_eq!(state.exit, Some(EXIT_UNPAIRED));
        // Off: stopped by hand, which is no failure.
        let off = "LoadState=loaded\nActiveState=inactive\nUnitFileState=disabled\n\
                   StatusText=\nExecMainStatus=0\n";
        assert_eq!(
            read_state(off),
            ServiceState {
                installed: true,
                ..Default::default()
            }
        );
        // The package isn't installed, or there's no systemd to ask.
        let missing = "LoadState=not-found\nActiveState=inactive\nUnitFileState=\n";
        assert_eq!(read_state(missing), ServiceState::default());
        assert_eq!(read_state(""), ServiceState::default());
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn settings_from_version_0_2_3_load_and_come_back_as_saved() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("deeper/sync.json");
        assert_eq!(Config::load(&file).unwrap(), Config::default());
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let old = r#"{"version": 1, "server": "https://a.example/", "later": {"x": 1}}"#;
        fs::write(&file, old).unwrap();
        let mut config = Config::load(&file).unwrap();
        assert_eq!(config.server.as_deref(), Some("https://a.example/"));
        config.root = Some("/music".into());
        config.save(&file).unwrap();
        assert_eq!(Config::load(&file).unwrap(), config);

        // Typed in by hand, it's still the same server; what isn't an
        // address stays as it is.
        for (typed, read) in [("a.example", "https://a.example/"), ("", "")] {
            fs::write(&file, serde_json::json!({ "server": typed }).to_string()).unwrap();
            assert_eq!(Config::load(&file).unwrap().server.as_deref(), Some(read));
        }
        fs::write(&file, b"{").unwrap();
        assert!(Config::load(&file).is_err());
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn a_server_is_kept_under_the_address_the_app_uses() {
        assert_eq!(
            server_url("n5pro.internal/coversync").unwrap(),
            "https://n5pro.internal/coversync/"
        );
        assert_eq!(
            server_url("http://127.0.0.1:8781").unwrap(),
            "http://127.0.0.1:8781/"
        );
        assert!(server_url("").is_err());
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn a_folder_has_to_be_there() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        assert_eq!(folder(dir).unwrap(), dir);
        assert!(
            folder(&dir.join("missing"))
                .unwrap_err()
                .contains("Create it")
        );
        fs::write(dir.join("file"), b"").unwrap();
        assert!(
            folder(&dir.join("file"))
                .unwrap_err()
                .contains("isn't a folder")
        );
    }
}
