//! What drives the app's window: the first launch sets it up, later
//! launches bring it up (and may switch servers), and the app's own pages'
//! commands, the proxies' reports and a page whose process ended all end up
//! changing what it shows.
//!
//! Qt runs on the main thread ([`crate::ffi`]); the proxies, the checks of a
//! server and the later launches, on the tokio runtime. Either side may ask
//! the window for something: the requests reach it in the order they're
//! made.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use coversync_desktop_core::local::Local;
use coversync_desktop_core::sync::{self, Overview, Panel, Systemd};
use coversync_desktop_core::tokens::Keychain;
use coversync_desktop_core::{ConfigLock, PairLink, Pairing, Problem, Shell, Store, server_arg};
use coversync_proxy::{AboutApp, AppCommands, Cookies, Upstream};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::runtime::Handle;
use tokio::sync::oneshot;
use url::Url;

use crate::bridge::{self, Reply, Request};
use crate::ffi::qt;
use crate::instance::Launch;
use crate::pages::{self, FALLBACK};
use crate::paths;

pub const APP_ID: &str = coversync_desktop_core::APP_ID;

/// Qt's `RenderProcessTerminationStatus`, for a page's process that ended
/// on its own.
const TERMINATED_NORMALLY: i32 = 0;
const TERMINATED_KILLED: i32 = 3;

static APP: OnceLock<App> = OnceLock::new();

/// The app's commands for the servers' pages, which come through their
/// proxies (see [`AppCommands`] for who may ask).
///
/// The interface only grows: a command or a feature is added, never changed,
/// so an older app works with a newer UI and the other way round. The UI asks
/// `capabilities` once and uses only what's listed.
struct Desktop;

impl AppCommands for Desktop {
    fn call(&self, _server: &Upstream, command: &str, args: Value) -> Option<Value> {
        match command {
            // `notify`: the page's notifications (the web's `Notification`)
            // are shown as the desktop's, without asking the user first.
            // `settings`: the app has a settings page of its own.
            // `theme`: the app keeps the theme, and draws what's its own in it.
            "capabilities" => Some(json!({
                "version": 1,
                "features": ["notify", "settings", "theme"],
                "theme": APP.get().and_then(App::kept_theme),
            })),
            // Over the server's page, which learns nothing from it and can't
            // reach into it.
            "open-settings" => {
                qt::open_settings();
                Some(json!({}))
            }
            "set-theme" => {
                App::get().keep_theme(args["theme"].as_str().unwrap_or_default());
                Some(json!({}))
            }
            _ => None,
        }
    }
}

/// What the desktop's folder chooser came to.
enum Chosen {
    Folder(String),
    /// Closed without choosing.
    Nothing,
    /// The desktop has no chooser to open.
    Unavailable,
}

/// What the fallback page shows.
#[derive(Serialize)]
struct Status {
    /// The server's URL, if one is set.
    server: Option<String>,
    /// Why the server's UI isn't showing.
    problem: Option<Problem>,
    /// The servers the app keeps something of, which the page can forget.
    remembered: Vec<String>,
}

pub struct App {
    runtime: Handle,
    shell: Arc<Shell>,
    /// The launches that came in before the first page was on its way, until
    /// it is.
    early: Mutex<Option<Vec<Launch>>>,
    /// The pairing link the app was started with, until the window is there
    /// to ask about it.
    first_link: Mutex<Option<PairLink>>,
    /// The questions the window is asking for the app, each waiting for its
    /// answer.
    questions: Mutex<HashMap<u64, oneshot::Sender<bool>>>,
    /// The folder choosers the window has open for the app (one at a time,
    /// as the window keeps it), each waiting for what's chosen.
    folders: Mutex<HashMap<u64, oneshot::Sender<Chosen>>>,
    next_question: AtomicU64,
    /// Background sync, as the settings page works it.
    sync: Panel,
    /// This computer's copy, as the proxies play from it.
    local: Arc<Local>,
    /// Held for the whole run: see [`ConfigLock`].
    _lock: ConfigLock,
}

impl App {
    /// The app, once [`App::start`] has set it up.
    pub fn get() -> &'static App {
        APP.get().expect("the app is set up before Qt starts")
    }

    /// The first launch: takes the settings' lock and returns the first
    /// page's URL. `env_server` is the launch's `COVERSYNC_SERVER`.
    pub fn start(
        runtime: Handle,
        args: Vec<String>,
        env_server: Option<String>,
    ) -> Result<String, String> {
        let config_dir = paths::config_dir();
        // Before anything reads the settings or the cookies.
        let lock = ConfigLock::take(&config_dir)?;
        let config = Store::open(config_dir.clone());
        let saved = config.get();
        let first_link = PairLink::among(args.iter().skip(1).cloned());
        let server = server_arg(args.into_iter().skip(1))
            .or(env_server)
            .or(saved.server);

        // Tracks this computer holds a copy of are played from the copy,
        // while sync is on.
        let local = Arc::new(Local::new(sync::file(), Arc::new(Systemd)));
        let shell = Arc::new(Shell::new(
            config,
            Cookies::open(config_dir.join("cookies.json")),
            // The proxy logs it.
            Arc::new(|unreachable| App::get().show_fallback(Problem::unreachable(unreachable))),
            Arc::new(Desktop),
            local.clone(),
            Pairing {
                tokens: Arc::new(Keychain::new(APP_ID)),
                about: AboutApp {
                    platform: "linux".to_owned(),
                    app_version: env!("CARGO_PKG_VERSION").to_owned(),
                    hostname: hostname(),
                },
                on_rejected: Arc::new(|refused| App::get().token_refused(refused)),
            },
        ));
        // Straight to the server's UI when there's a server; the fallback
        // page takes over if it can't be reached.
        let first_url = match server.map(|server| runtime.block_on(shell.open(&server))) {
            Some(Ok(proxy)) => proxy.entry_url(),
            Some(Err(problem)) => {
                problem.log();
                shell.set_problem(Some(problem));
                FALLBACK.to_owned()
            }
            None => FALLBACK.to_owned(),
        };

        APP.get_or_init(|| App {
            runtime,
            shell,
            early: Mutex::new(Some(Vec::new())),
            first_link: Mutex::new(first_link),
            questions: Mutex::new(HashMap::new()),
            folders: Mutex::new(HashMap::new()),
            next_question: AtomicU64::new(1),
            sync: Panel::new(sync::file(), Arc::new(Systemd)),
            local,
            _lock: lock,
        });
        Ok(first_url)
    }

    /// The theme last picked in a server's UI.
    fn kept_theme(&self) -> Option<String> {
        self.shell.config.get().theme
    }

    /// The theme for the app's window and pages: the one picked, if this version of the app has it.
    pub fn theme(&self) -> String {
        self.kept_theme()
            .filter(|name| pages::has_theme(name))
            .unwrap_or_else(|| "default".to_owned())
    }

    /// Keeps the theme picked in a server's UI, also one only a newer app has: the UI asks for it
    /// back. A name is all a page can give, so it can't make the app's own questions unreadable.
    fn keep_theme(&self, name: &str) {
        let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
        if name.is_empty() || name.len() > 32 || !name.chars().all(plain) {
            return;
        }
        if let Err(err) = self
            .shell
            .config
            .update(|config| config.theme = Some(name.to_owned()))
        {
            tracing::warn!("couldn't save the theme: {err}");
        }
        qt::set_theme(&self.theme());
    }

    /// Shows the fallback page, saying what went wrong. Any thread.
    fn show_fallback(&self, problem: Problem) {
        self.shell.set_problem(Some(problem));
        qt::load(FALLBACK);
    }

    /// The first page is on its way: handles the launches that waited for it.
    pub fn started(&'static self) {
        let waiting = self.early.lock().unwrap().take();
        if let Some(link) = self.first_link.lock().unwrap().take() {
            self.pair_from_link(link);
        }
        for launch in waiting.into_iter().flatten() {
            self.launched_again(launch);
        }
    }

    /// A server refused this computer's token (the device was removed
    /// there): the token is forgotten, and if the window shows that server,
    /// the fallback page says so and offers to pair again. Any thread.
    fn token_refused(&'static self, refused: Upstream) {
        self.runtime.spawn(async move {
            // After a pairing or a switch under way, and before the next: a
            // new pairing's token isn't the one refused, and mustn't be
            // removed from the keychain along with it.
            let _navigation = self.shell.navigation.lock().await;
            if let Some(problem) = self.shell.rejected(refused).await {
                self.show_fallback(problem);
            }
        });
    }

    /// Asks the user `message` in the window's own dialog, with a button
    /// saying `accept` and, unless `cancel` is empty, one saying `cancel`.
    /// `false` also when the window closes before an answer.
    async fn ask(&self, message: &str, accept: &str, cancel: &str) -> bool {
        let id = self.next_question.fetch_add(1, Ordering::Relaxed);
        let (answer, answered) = oneshot::channel();
        self.questions.lock().unwrap().insert(id, answer);
        qt::ask(id, message, accept, cancel);
        answered.await.unwrap_or(false)
    }

    /// The window's answer to a question of [`App::ask`]'s.
    pub fn answered(&self, id: u64, accepted: bool) {
        if let Some(answer) = self.questions.lock().unwrap().remove(&id) {
            let _ = answer.send(accepted);
        }
    }

    /// Opens the desktop's folder chooser and waits for what's chosen.
    async fn choose_folder(&self) -> Chosen {
        let id = self.next_question.fetch_add(1, Ordering::Relaxed);
        let (answer, answered) = oneshot::channel();
        self.folders.lock().unwrap().insert(id, answer);
        qt::choose_folder(id);
        answered.await.unwrap_or(Chosen::Nothing)
    }

    /// The window's answer to [`App::choose_folder`].
    pub fn folder_chosen(&self, id: u64, path: &str, available: bool) {
        if let Some(answer) = self.folders.lock().unwrap().remove(&id) {
            let _ = answer.send(match (available, path) {
                (false, _) => Chosen::Unavailable,
                (true, "") => Chosen::Nothing,
                (true, path) => Chosen::Folder(path.to_owned()),
            });
        }
    }

    /// The server the window shows, as sync names it, and whether this
    /// computer is paired with it.
    fn shown_server(&self) -> (Option<String>, bool) {
        let server = self
            .shell
            .current()
            .and_then(|proxy| proxy.upstream())
            .map(|upstream| upstream.url());
        let paired = server
            .as_ref()
            .is_some_and(|url| self.shell.config.get().paired.contains_key(url));
        (server, paired)
    }

    /// What the settings page shows, as the answer to one of its commands.
    fn settings(&self) -> Result<Overview, Problem> {
        let (server, paired) = self.shown_server();
        self.sync.overview(server.as_deref(), paired)
    }

    /// A pairing link was opened (`coversync://pair?server=…&code=…`, from
    /// the server's Add device): pairs this computer with its server, once
    /// the user has said so. A link can come from anywhere, so nothing
    /// happens, and nothing is sent, before that. What goes wrong is said
    /// in a dialog, and the page the window shows stays.
    fn pair_from_link(&'static self, link: PairLink) {
        self.runtime.spawn(async move {
            // As the app reads the address, which is what it would pair with.
            let server = match Upstream::parse(&link.server) {
                Ok(upstream) => upstream.url(),
                Err(err) => {
                    tracing::warn!("ignoring a pairing link: {err}");
                    let message = format!("Invalid pairing link.\n\n{err}");
                    self.ask(&message, "OK", "").await;
                    return;
                }
            };
            tracing::info!("a pairing link for {server}: asking");
            let question = format!(
                "Pair this device with {server}?\n\nThe app will connect to this server as a \
                 paired device. Continue only if you created this link yourself in that \
                 server's Add device page."
            );
            if !self.ask(&question, "Pair", "Cancel").await {
                tracing::info!("not pairing with {server}: declined");
                return;
            }
            let _navigation = self.shell.navigation.lock().await;
            match self.shell.pair(&server, &link.code).await {
                Ok(proxy) => qt::load(&proxy.entry_url()),
                Err(problem) => {
                    problem.log();
                    let message = format!("{}\n\n{}", problem.title, problem.message);
                    self.ask(&message, "OK", "").await;
                }
            }
        });
    }

    /// Another launch of the app: brings the window up, and shows the server
    /// it was given with `--server` (or `COVERSYNC_SERVER`), if any, for this
    /// run, unchecked as at the first launch. The launch's activation token
    /// goes to the window, so the compositor may raise and focus it (GNOME
    /// and KDE do; Hyprland only with `focus_on_activate`). Any thread.
    pub fn launched_again(&'static self, launch: Launch) {
        // Whole, token and all: a launch that waits can still bring the
        // window to the front once it is handled.
        if let Some(waiting) = self.early.lock().unwrap().as_mut() {
            return waiting.push(launch);
        }
        qt::raise(launch.activation_token.as_deref().unwrap_or_default());
        // A pairing link is the whole of what its launch asks.
        if let Some(link) = PairLink::among(launch.args.iter().skip(1).cloned()) {
            return self.pair_from_link(link);
        }
        let Some(server) = server_arg(launch.args.into_iter().skip(1)).or(launch.env_server) else {
            return;
        };
        self.runtime.spawn(async move {
            let _navigation = self.shell.navigation.lock().await;
            // Already shown, once earlier launches are through: the page, and
            // whatever it's playing, stays.
            if self.shell.shows(&server) {
                return;
            }
            match self.shell.open(&server).await {
                Ok(proxy) => qt::load(&proxy.entry_url()),
                Err(problem) => {
                    problem.log();
                    self.show_fallback(problem);
                }
            }
        });
    }

    /// A command from the fallback page or the settings page. Only the
    /// app's own pages may use them: see [`bridge::allowed`].
    pub fn on_request(&'static self, id: u64, initiator: &str, page: &str, body: &[u8]) {
        let reply = Reply::new(id);
        if !bridge::allowed(initiator, page) {
            tracing::warn!("refused a command from {initiator} while showing {page}");
            reply.err(Problem::new(
                "Not allowed",
                "Server pages can't run app commands.",
            ));
            return;
        }
        let request = match Request::read(body) {
            Ok(request) => request,
            Err(problem) => return reply.err(problem),
        };
        match request {
            Request::Status {} => reply.ok(Status {
                server: self.shown_server().0,
                problem: self.shell.problem(),
                remembered: self.shell.remembered(),
            }),
            Request::Connect {
                server,
                without_token,
            } => {
                self.runtime.spawn(async move {
                    let _navigation = self.shell.navigation.lock().await;
                    let opened = self.shell.switch(server, !without_token).await;
                    // Under the lock, so a later switch can't open first.
                    reply.result(opened.map(|proxy| qt::load(&proxy.entry_url())));
                });
            }
            Request::Check { server } => {
                self.runtime.spawn(async move {
                    reply.result(self.shell.probe(&server).await);
                });
            }
            Request::Pair { server, code } => {
                self.runtime.spawn(async move {
                    let _navigation = self.shell.navigation.lock().await;
                    let opened = self.shell.pair(&server, &code).await;
                    reply.result(opened.map(|proxy| qt::load(&proxy.entry_url())));
                });
            }
            Request::Forget { server } => {
                self.runtime.spawn(async move {
                    let _navigation = self.shell.navigation.lock().await;
                    reply.result(self.shell.forget_server(&server).await);
                });
            }
            // systemctl is waited for off the main thread, which is where
            // commands arrive.
            Request::Settings {} => {
                self.runtime
                    .spawn_blocking(move || reply.result(self.settings()));
            }
            Request::SyncTurn { on } => {
                self.runtime.spawn_blocking(move || {
                    let (server, paired) = self.shown_server();
                    let turned = self.sync.turn(on, server.as_deref(), paired);
                    // Whether tracks play from the copy follows.
                    self.local.forget();
                    reply.result(turned.and_then(|()| self.settings()));
                });
            }
            Request::SyncChooseFolder {} => {
                self.runtime.spawn(async move {
                    let folder = match self.choose_folder().await {
                        Chosen::Folder(folder) => folder,
                        Chosen::Nothing => {
                            self.runtime
                                .spawn_blocking(move || reply.result(self.settings()));
                            return;
                        }
                        Chosen::Unavailable => {
                            return reply.err(Problem::new(
                                "No folder chooser available",
                                "No system folder chooser (desktop portal) is available. Set \
                                 the folder from a terminal with `coversync setup --root \
                                 <folder>`.",
                            ));
                        }
                    };
                    self.runtime.spawn_blocking(move || {
                        let set = self.sync.set_folder(folder.as_ref());
                        self.local.forget();
                        reply.result(set.and_then(|()| self.settings()));
                    });
                });
            }
            Request::CloseSettings {} => {
                qt::close_settings();
                reply.ok(());
            }
        }
    }

    /// Whether the page at `origin` may show notifications: a server's UI,
    /// from one of the app's proxies. Any other page the window comes to
    /// show (a link followed out of the UI) may not.
    pub fn may_notify(&self, origin: &str) -> bool {
        Url::parse(origin).is_ok_and(|origin| self.shell.is_proxied(&origin))
    }

    /// The process that draws the page ended (`status` is Qt's
    /// `RenderProcessTerminationStatus`): the view would keep its last frame,
    /// or a blank one, and never come back.
    pub fn render_terminated(&self, status: i32, exit_code: i32) {
        let message = match status {
            // The app closing its own view.
            TERMINATED_NORMALLY => return,
            TERMINATED_KILLED => {
                "The web renderer process was terminated by the system, possibly due to high \
                 memory usage."
            }
            _ => "The web renderer process crashed.",
        };
        tracing::error!("{message} (status {status}, exit code {exit_code})");
        self.show_fallback(Problem::new("Page crashed", message));
    }
}

/// This computer's name, for the server's list of devices; empty if it has
/// none to tell.
fn hostname() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|name| name.trim().to_owned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Bugs caught: 0, False positives: 0
    #[test]
    fn a_servers_ui_hears_what_the_app_can_do() {
        let server = Upstream::parse("https://music.example/coversync/").unwrap();
        let ask = |command| Desktop.call(&server, command, json!({}));
        assert_eq!(
            ask("capabilities"),
            Some(
                json!({ "version": 1, "features": ["notify", "settings", "theme"], "theme": null })
            )
        );
        assert_eq!(ask("connect"), None, "the fallback page's, not a server's");
    }
}
