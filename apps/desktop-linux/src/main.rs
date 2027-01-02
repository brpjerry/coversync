//! The coversync desktop app for Linux: one Qt 6 window onto a coversync
//! server's UI, in Qt WebEngine (Chromium).
//!
//! The UI comes from the server, through a proxy on 127.0.0.1
//! (`coversync-proxy`) that streams everything both ways and keeps the
//! server's path prefix; each server gets its own (see
//! [`coversync_desktop_core::shell`]). When no server is set, it can't be
//! reached, or the page's process ends, the window shows the app's own
//! fallback page ([`pages`]), where the server can be retried or changed.
//! One instance runs at a time: launching it again brings its window up
//! ([`instance`]).
//!
//! The window itself is Qt's, in C++ and QML (`cpp/`, `window.qml`); Rust
//! reaches it through [`ffi`].

mod app;
mod bridge;
mod ffi;
mod instance;
mod momentum;
mod pages;
mod paths;

use std::process::ExitCode;

use coversync_desktop_core::{SERVER_ENV, config_dir, log_filter};

use app::{APP_ID, App};
use ffi::qt;
use instance::{Claim, Launch};

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

fn main() -> ExitCode {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--version")
    {
        println!("coversync-desktop {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    tracing_subscriber::fmt()
        .with_env_filter(log_filter(&std::env::var("RUST_LOG").unwrap_or_default()))
        .with_writer(std::io::stderr)
        .init();

    // Lossily: an argument that isn't UTF-8 (the program's own path, say)
    // mustn't keep the app from starting.
    let args: Vec<String> = std::env::args_os()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let env_server = env(SERVER_ENV);

    // One instance: a later launch hands its arguments (and environment) to
    // the first and ends.
    let socket = instance::socket_path(&config_dir());
    let claim = match &socket {
        Some(socket) => instance::claim(socket),
        None => Err(std::io::Error::other(
            "XDG_RUNTIME_DIR is not set; single-instance socket unavailable",
        )),
    };
    let mut listening = match claim {
        Ok(Claim::First(listening)) => Some(listening),
        Ok(Claim::Running(stream)) => {
            let launch = Launch {
                args,
                env_server,
                activation_token: env("XDG_ACTIVATION_TOKEN"),
            };
            return match instance::hand_over(stream, &launch) {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    let message = format!(
                        "coversync is already running, but didn't accept this launch: {err}"
                    );
                    tracing::error!("{message}");
                    qt::show_error(APP_ID, &message);
                    ExitCode::FAILURE
                }
            };
        }
        // Without it the settings' lock still keeps a second instance out.
        Err(err) => {
            tracing::warn!("single-instance socket unavailable: {err}");
            None
        }
    };

    // The proxies, the servers' checks and the later launches run here; Qt on
    // the main thread.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("coversync-proxy")
        .enable_all()
        .build()
        .expect("the app's runtime");

    let first_url = match App::start(runtime.handle().clone(), args, env_server) {
        Ok(url) => url,
        Err(message) => {
            tracing::error!("{message}");
            drop(listening);
            qt::show_error(APP_ID, &message);
            return ExitCode::FAILURE;
        }
    };
    if let Some(listening) = &mut listening {
        listening.serve(runtime.handle(), |launch| App::get().launched_again(launch));
    }
    // Asked to end (a session logging out, Ctrl+C): close the window, so the
    // run ends as it does when the user closes it.
    runtime.spawn(async {
        use tokio::signal::unix::{SignalKind, signal};
        let (Ok(mut term), Ok(mut int), Ok(mut hup)) = (
            signal(SignalKind::terminate()),
            signal(SignalKind::interrupt()),
            signal(SignalKind::hangup()),
        ) else {
            return;
        };
        loop {
            tokio::select! {
                _ = term.recv() => {}
                _ = int.recv() => {}
                _ = hup.recv() => {}
            }
            // Kept until the window is there to close, if it isn't yet.
            qt::quit();
        }
    });

    let options = qt::Options {
        app_id: APP_ID.to_owned(),
        first_url,
        storage_dir: paths::storage_dir().to_string_lossy().into_owned(),
        cache_dir: paths::cache_dir().to_string_lossy().into_owned(),
        csp: pages::CSP.to_owned(),
        scheme: pages::SCHEME.to_owned(),
        origin: pages::ORIGIN.to_owned(),
        bridge_url: pages::BRIDGE.to_owned(),
        settings_url: pages::SETTINGS.to_owned(),
        theme: App::get().theme(),
    };
    let status = qt::run(&options);
    drop(listening);
    ExitCode::from(u8::try_from(status).unwrap_or(1))
}
