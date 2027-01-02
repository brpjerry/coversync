//! `coversync`: see the library crate.

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Parser, Subcommand};
use coversync_cli::agent::{self, Settings, Shows, Stop};
use coversync_cli::config::{self, Config};
use coversync_cli::notify::Notifier;
use coversync_cli::system::System;
use coversync_desktop_core::APP_ID;
use coversync_desktop_core::tokens::Keychain;
use coversync_replica::CancellationToken;
use tokio::signal::unix::{SignalKind, signal};

/// The settings can't be used as they are: nothing a restart mends.
const EXIT_SETUP: u8 = 2;
/// This computer isn't paired with the server, or not any more.
const EXIT_UNPAIRED: u8 = 3;

/// Sync a coversync server's Library to a local folder.
#[derive(Parser, Debug)]
#[command(name = "coversync", version)]
struct Args {
    /// Path to the sync settings file (default:
    /// $XDG_CONFIG_HOME/io.github.brpjerry.coversync/sync.json).
    #[arg(long, global = true, value_name = "FILE")]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Run the background sync agent until stopped.
    ///
    /// Syncs the local folder whenever the server's Library changes, after the
    /// device's quiet period in Sync setup, or immediately on Sync now. Uses
    /// the server and folder from the settings file, and the coversync desktop
    /// app's pairing with that server. This is the command run by the
    /// coversync-agent user service.
    Run,
    /// Show or update local sync settings.
    ///
    /// Without options, prints the current server and folder. The local folder
    /// path is never sent to the server. Pair this computer in the coversync
    /// desktop app.
    Setup {
        /// Server URL to sync with (for example, https://n5pro.internal/coversync).
        #[arg(long, value_name = "URL")]
        server: Option<String>,
        /// Local folder to sync the Library into (must already exist).
        #[arg(long, value_name = "DIR")]
        root: Option<PathBuf>,
    },
}

/// The status, to systemd and the log.
struct Status(Notifier);

impl Shows for Status {
    fn status(&self, text: &str) {
        tracing::debug!("{text}");
        self.0.status(text);
    }
}

fn main() -> ExitCode {
    let args = Args::parse();
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| "coversync=info,coversync_cli=info,coversync_replica=info".into());
    let log = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(std::io::stderr().is_terminal())
        .with_writer(std::io::stderr);
    // The journal stamps each line itself.
    if std::env::var_os("JOURNAL_STREAM").is_some() {
        log.without_time().init();
    } else {
        log.init();
    }
    let file = args.config.clone().unwrap_or_else(config::file);
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(e) => return fail(EXIT_SETUP, &format!("Couldn't start: {e}.")),
    };
    let done = runtime.block_on(async {
        match args.command {
            Command::Run => run(&file).await,
            Command::Setup { server, root } => setup(&file, server, root),
        }
    });
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err((code, why)) => fail(code, &why),
    }
}

fn fail(code: u8, why: &str) -> ExitCode {
    eprintln!("coversync: {why}");
    ExitCode::from(code)
}

type Done = Result<(), (u8, String)>;

fn setup_error(why: String) -> (u8, String) {
    (EXIT_SETUP, why)
}

async fn run(file: &Path) -> Done {
    let config = Config::load(file).map_err(setup_error)?;
    let (server, root) = resolve(config).map_err(setup_error)?;
    tracing::info!(server, root = %root.display(), "starting sync agent");

    let status = Arc::new(Status(Notifier::from_env()));
    let shutdown = CancellationToken::new();
    let listening = |kind| signal(kind).map_err(|e| setup_error(format!("Couldn't start: {e}.")));
    let mut terminate = listening(SignalKind::terminate())?;
    let mut interrupt = listening(SignalKind::interrupt())?;
    let settings = Settings {
        server,
        root,
        tokens: Arc::new(Keychain::new(APP_ID)),
        state_file: Some(config::state_file()),
        look_again: agent::LOOK_AGAIN,
    };
    status.0.ready();
    status.status("Starting.");
    let system = System::desktop().await;
    let agent = agent::run(settings, system, status.clone(), shutdown.clone());
    tokio::pin!(agent);
    let ended = loop {
        tokio::select! {
            ended = &mut agent => break ended,
            _ = terminate.recv() => shutdown.cancel(),
            _ = interrupt.recv() => shutdown.cancel(),
        }
        status.0.stopping();
        status.status("Stopping.");
    };
    match ended {
        Ok(()) => {
            tracing::info!("sync agent stopped");
            Ok(())
        }
        Err(stop) => {
            status.status(&stop.to_string());
            let code = match stop {
                Stop::NotPaired | Stop::Refused => EXIT_UNPAIRED,
                Stop::Setup(_) => EXIT_SETUP,
            };
            Err((code, stop.to_string()))
        }
    }
}

/// The server and the folder in the settings.
fn resolve(config: Config) -> Result<(String, PathBuf), String> {
    if let Some(file) = config.token_file() {
        return Err(format!(
            "The settings name a token file ({file}), which is no longer supported. Pair this \
             computer in the coversync app and turn sync off and on again there, or remove \
             \"token_file\" from the settings file."
        ));
    }
    let server = config.server.ok_or(
        "No server is set. Enable sync in the coversync app settings, or run `coversync \
         setup --server <url> --root <folder>`.",
    )?;
    let root = config.root.ok_or(
        "No folder is set. Choose a folder in the coversync app settings, or run `coversync setup \
         --root <folder>`.",
    )?;
    // Not checked for being there: a folder on a disk that isn't mounted
    // yet is waited for.
    Ok((config::server_url(&server)?, config::path(&root)?))
}

fn setup(file: &Path, server: Option<String>, root: Option<PathBuf>) -> Done {
    let mut config = Config::load(file).map_err(setup_error)?;
    let changing = server.is_some() || root.is_some();
    if let Some(server) = server {
        config.server = Some(config::server_url(&server).map_err(setup_error)?);
    }
    if let Some(root) = root {
        config.root = Some(config::folder(&root).map_err(setup_error)?);
    }
    if changing {
        config.save(file).map_err(setup_error)?;
    }
    let or_unset = |value: Option<String>| value.unwrap_or_else(|| "not set".into());
    println!("Server: {}", or_unset(config.server));
    println!(
        "Folder: {}",
        or_unset(config.root.map(|p| p.display().to_string()))
    );
    if changing {
        println!("Saved to {}.", file.display());
        println!(
            "Restart the sync agent to apply changes: systemctl --user restart coversync-agent"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Bugs caught: 0, False positives: 0
    #[test]
    fn the_agent_runs_with_the_settings_or_says_what_they_lack() {
        let read = |json: serde_json::Value| resolve(serde_json::from_value(json).unwrap());
        assert_eq!(
            read(serde_json::json!({
                "version": 1, "server": "music.example/coversync", "root": "/music", "later": 1
            })),
            Ok(("https://music.example/coversync/".into(), "/music".into()))
        );
        for (settings, lacking) in [
            (serde_json::json!({}), "No server is set"),
            (
                serde_json::json!({"server": "a.example"}),
                "No folder is set",
            ),
            // Version 0.2.3 could keep the token in a file.
            (
                serde_json::json!({"server": "a.example", "root": "/music", "token_file": "/keys/a"}),
                "token file (/keys/a)",
            ),
        ] {
            let why = read(settings).unwrap_err();
            assert!(why.contains(lacking), "{why}");
        }
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn setup_changes_what_its_given_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let file = dir.join("sync.json");
        setup(&file, Some("a.example".into()), Some(dir.into())).unwrap();
        setup(&file, Some("b.example".into()), None).unwrap();
        let saved = Config::load(&file).unwrap();
        assert_eq!(saved.server.as_deref(), Some("https://b.example/"));
        assert_eq!(saved.root.as_deref(), Some(dir));

        // Only looking changes nothing, nor does a folder that isn't there.
        let before = std::fs::read(&file).unwrap();
        setup(&file, None, None).unwrap();
        assert!(setup(&file, None, Some(dir.join("missing"))).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), before);
    }
}
