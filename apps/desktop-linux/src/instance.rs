//! One instance of the app at a time: a later launch hands what it was asked
//! (its arguments, its `COVERSYNC_SERVER`, the token that lets the window
//! come to the front) to the first over a socket, and ends.
//!
//! The first is the one that has the lock on the settings folder. The socket
//! is in that folder too, so an app started with other settings
//! (`XDG_CONFIG_HOME`) is an instance of its own.

use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use coversync_desktop_core::config;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

/// How long a launch waits for the first instance to take it.
const TIMEOUT: Duration = Duration::from_secs(5);

/// What a launch asks of the app.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Launch {
    /// Its arguments, the program's name first.
    pub args: Vec<String>,
    /// Its `COVERSYNC_SERVER`.
    pub env_server: Option<String>,
    /// Its `XDG_ACTIVATION_TOKEN`: what the desktop gave it so that its
    /// window may take the focus.
    pub activation_token: Option<String>,
}

pub enum Claim {
    /// No instance was running: this is it, for as long as it keeps the lock.
    /// Without a socket later launches can't reach it.
    First(File, Option<UnixListener>),
    /// One is: hand the launch over.
    Running(UnixStream),
}

/// Where the instance that uses `config_dir` takes later launches.
pub fn socket(config_dir: &Path) -> PathBuf {
    config_dir.join("socket")
}

/// Becomes the instance that uses `config_dir`, or reaches the one that is.
pub fn claim(config_dir: &Path) -> Result<Claim, String> {
    let path = socket(config_dir);
    let until = Instant::now() + TIMEOUT;
    loop {
        if let Some(lock) = config::lock(config_dir)? {
            // Left by an instance that didn't get to remove it.
            let _ = fs::remove_file(&path);
            let listener = match UnixListener::bind(&path) {
                Ok(listener) => Some(listener),
                // The lock was there already, but nothing new can be saved.
                Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
                    return Err(format!(
                        "Can't use the settings folder {}: {err}.",
                        config_dir.display()
                    ));
                }
                Err(err) => {
                    tracing::warn!("no socket at {}: {err}", path.display());
                    None
                }
            };
            return Ok(Claim::First(lock, listener));
        }
        match UnixStream::connect(&path) {
            Ok(stream) => return Ok(Claim::Running(stream)),
            // It has the lock but not the socket yet, or it is ending.
            Err(_) if Instant::now() < until => thread::sleep(Duration::from_millis(50)),
            Err(err) => {
                return Err(format!(
                    "coversync is already running using the settings in {}, but can't be reached \
                     ({err}). Use the open window, or close it before starting a new instance.",
                    config_dir.display()
                ));
            }
        }
    }
}

/// Hands `launch` to the running instance, and waits until it has it.
pub fn hand_over(mut stream: UnixStream, launch: &Launch) -> io::Result<()> {
    stream.set_read_timeout(Some(TIMEOUT))?;
    let mut line = serde_json::to_vec(launch)?;
    line.push(b'\n');
    stream.write_all(&line)?;
    let mut answer = String::new();
    BufReader::new(stream).read_line(&mut answer)?;
    if answer.trim() == "ok" {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "running instance did not acknowledge the launch",
        ))
    }
}

/// Passes each later launch to `on_launch`.
pub async fn serve(listener: UnixListener, on_launch: impl Fn(Launch)) -> io::Result<()> {
    listener.set_nonblocking(true)?;
    let listener = tokio::net::UnixListener::from_std(listener)?;
    loop {
        let taken = async {
            let (stream, _) = listener.accept().await?;
            let mut stream = tokio::io::BufReader::new(stream);
            let mut line = String::new();
            stream.read_line(&mut line).await?;
            on_launch(serde_json::from_str(&line)?);
            stream.write_all(b"ok\n").await
        };
        if let Err(err) = taken.await {
            tracing::warn!("failed to take a later launch: {err}");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Barrier;
    use std::sync::mpsc::{Receiver, channel};

    use tokio::runtime::Runtime;

    use super::*;

    fn launch(server: &str) -> Launch {
        Launch {
            args: vec!["coversync-desktop".into(), format!("--server={server}")],
            env_server: None,
            activation_token: Some("token".into()),
        }
    }

    /// Takes launches at `listener`, as the app does once it's set up.
    fn serving(listener: UnixListener) -> (Runtime, Receiver<Launch>) {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let (sent, received) = channel();
        runtime.spawn(serve(listener, move |launch| sent.send(launch).unwrap()));
        (runtime, received)
    }

    fn hand_to_running(config_dir: &Path, launch: &Launch) {
        let Claim::Running(stream) = claim(config_dir).unwrap() else {
            panic!("the first instance is running");
        };
        hand_over(stream, launch).unwrap();
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn a_later_launch_reaches_the_first() {
        let dir = tempfile::tempdir().unwrap();
        // As after a crash: bound, then closed without removing the file.
        drop(UnixListener::bind(socket(dir.path())).unwrap());
        let Claim::First(lock, listener) = claim(dir.path()).unwrap() else {
            panic!("nothing was running");
        };
        let (_runtime, received) = serving(listener.unwrap());
        for server in ["https://a/", "https://b/"] {
            hand_to_running(dir.path(), &launch(server));
            assert_eq!(received.recv_timeout(TIMEOUT).unwrap(), launch(server));
        }
        drop(lock);
        assert!(matches!(claim(dir.path()).unwrap(), Claim::First(..)));
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn of_two_launches_at_the_same_moment_one_reaches_the_other() {
        for _ in 0..50 {
            let dir = tempfile::tempdir().unwrap();
            let both = Barrier::new(2);
            let claims = thread::scope(|scope| {
                let start = || {
                    both.wait();
                    claim(dir.path()).unwrap()
                };
                [scope.spawn(start), scope.spawn(start)].map(|one| one.join().unwrap())
            });
            assert!(matches!(
                claims,
                [Claim::First(_, Some(_)), Claim::Running(_)]
                    | [Claim::Running(_), Claim::First(_, Some(_))]
            ));
        }
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn a_launch_waits_for_the_socket_of_one_that_just_started() {
        let dir = tempfile::tempdir().unwrap();
        let _lock = config::lock(dir.path()).unwrap().unwrap();
        thread::scope(|scope| {
            scope.spawn(|| hand_to_running(dir.path(), &launch("https://a/")));
            thread::sleep(Duration::from_millis(200));
            let listener = UnixListener::bind(socket(dir.path())).unwrap();
            let (_runtime, received) = serving(listener);
            assert_eq!(
                received.recv_timeout(TIMEOUT).unwrap(),
                launch("https://a/")
            );
        });
    }
}
