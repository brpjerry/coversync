//! The bridge between the app (Rust) and its window (Qt, in `cpp/`).
//!
//! Qt runs on the main thread, inside [`run`], which returns when the window
//! closes. The functions under "any thread" may be called from the runtime's
//! threads: each hands its work to the main thread, in the order called.
//! What Qt calls back (`extern "Rust"`) always runs on the main thread.

#[cxx::bridge]
pub mod qt {
    /// What the window starts with.
    struct Options {
        /// The app's ID: the window's Wayland app ID, which a desktop
        /// environment matches to the app's desktop entry.
        app_id: String,
        /// The first page.
        first_url: String,
        /// Where the web view keeps local storage and the like.
        storage_dir: String,
        /// Where it keeps its HTTP cache.
        cache_dir: String,
        /// The Content-Security-Policy of the app's own pages.
        csp: String,
        /// The scheme of the app's own pages.
        scheme: String,
        /// Their origin.
        origin: String,
        /// Where the app's own pages send their commands.
        bridge_url: String,
        /// The settings page, which the window shows over the page it's on.
        settings_url: String,
        /// The theme the window draws in.
        theme: String,
    }

    /// A two-finger movement, as the window saw it: when (the device's time
    /// and the window's, in seconds) and how far, in angle units.
    #[derive(Clone, Copy)]
    struct Sample {
        time: f64,
        arrived: f64,
        x: f64,
        y: f64,
    }

    /// A coast under way: the fingers' speed, slowing; what the speed on
    /// screen had over or under it, fading; and the fraction of an angle unit
    /// not sent yet.
    #[derive(Clone, Copy)]
    struct CoastState {
        velocity_x: f64,
        velocity_y: f64,
        excess_x: f64,
        excess_y: f64,
        carry_x: f64,
        carry_y: f64,
    }

    /// What one step of a coast scrolls by, and whether it was the last.
    struct CoastStep {
        dx: i32,
        dy: i32,
        done: bool,
    }

    unsafe extern "C++" {
        include!("shell.h");

        /// Opens the window and runs Qt until it closes. Main thread.
        fn run(options: &Options) -> i32;

        /// Shows `message` in a window of its own, and returns once it's
        /// closed. For a launch that can't open the app's window; main
        /// thread, and not alongside [`run`].
        fn show_error(app_id: &str, message: &str);

        // Any thread.

        /// Loads `url` in the window.
        fn load(url: &str);

        /// Brings the window up, with the launch's activation token if it
        /// had one (empty otherwise).
        fn raise(activation_token: &str);

        /// Answers command `id` of one of the app's own pages with `body` (JSON).
        fn bridge_reply(id: u64, body: &[u8]);

        /// Asks the user something over the page, in the window's own
        /// dialog: `message`, with a button that says `accept` and, unless
        /// `cancel` is empty, one that says `cancel`. `answered(id, …)`
        /// follows.
        fn ask(id: u64, message: &str, accept: &str, cancel: &str);

        /// Shows the app's settings page over the page the window is on.
        fn open_settings();

        /// Takes the settings page away again.
        fn close_settings();

        /// Draws the window in `theme`.
        fn set_theme(theme: &str);

        /// Opens the desktop's folder chooser. `folder_chosen(id, …)`
        /// follows.
        fn choose_folder(id: u64);

        /// Closes the window, which ends [`run`].
        fn quit();
    }

    extern "Rust" {
        /// The content type of the app's own page at `path` (`/index.html`),
        /// or nothing if there's no such page.
        fn app_page_type(path: &str) -> &'static str;

        /// That page's bytes.
        fn app_page_body(path: &str) -> Vec<u8>;

        /// A command from a page (`body`, JSON), to answer with
        /// `bridge_reply(id, …)`. `initiator` is the origin that sent it and
        /// `page` the address the window shows.
        fn bridge_request(id: u64, initiator: &str, page: &str, body: &[u8]);

        /// The process that draws the page ended: `status` is Qt's
        /// `RenderProcessTerminationStatus`.
        fn render_terminated(status: i32, exit_code: i32);

        /// The first page is on its way.
        fn started();

        /// The user answered the question `id` (see `ask`): with its accept
        /// button, or not.
        fn answered(id: u64, accepted: bool);

        /// The folder chosen for `choose_folder(id)`: its path, or nothing
        /// if the chooser was closed. `available` is false when the desktop
        /// has no folder chooser to open.
        fn folder_chosen(id: u64, path: &str, available: bool);

        /// Whether the page at `origin` may show notifications: asked when
        /// it asks for the permission.
        fn may_notify(origin: &str) -> bool;

        // Momentum's arithmetic: see `crate::momentum`.

        fn momentum_looks_like_lift_flush(samples: &[Sample], dx: f64, dy: f64, now: f64) -> bool;
        /// Whether a coast starts, which `state` then is. `holding` says
        /// whether `(held_x, held_y)` is a report held back.
        fn momentum_coast_start(
            samples: &[Sample],
            holding: bool,
            held_x: f64,
            held_y: f64,
            now: f64,
            state: &mut CoastState,
        ) -> bool;
        fn momentum_coast_step(state: &mut CoastState, dt: f64) -> CoastStep;
    }
}

use crate::app::App;
use crate::{momentum, pages};

fn app_page_type(path: &str) -> &'static str {
    pages::find(path).map_or("", |page| page.content_type)
}

fn app_page_body(path: &str) -> Vec<u8> {
    pages::find(path).map_or_else(Vec::new, |page| page.body(&App::get().theme()))
}

fn bridge_request(id: u64, initiator: &str, page: &str, body: &[u8]) {
    App::get().on_request(id, initiator, page, body);
}

fn render_terminated(status: i32, exit_code: i32) {
    App::get().render_terminated(status, exit_code);
}

fn started() {
    App::get().started();
}

fn answered(id: u64, accepted: bool) {
    App::get().answered(id, accepted);
}

fn folder_chosen(id: u64, path: &str, available: bool) {
    App::get().folder_chosen(id, path, available);
}

fn may_notify(origin: &str) -> bool {
    App::get().may_notify(origin)
}

fn momentum_looks_like_lift_flush(samples: &[qt::Sample], dx: f64, dy: f64, now: f64) -> bool {
    momentum::looks_like_lift_flush(samples, dx, dy, now)
}

fn momentum_coast_start(
    samples: &[qt::Sample],
    holding: bool,
    held_x: f64,
    held_y: f64,
    now: f64,
    state: &mut qt::CoastState,
) -> bool {
    let start = momentum::coast_start(samples, holding.then_some((held_x, held_y)), now);
    if let Some(start) = start {
        *state = start;
    }
    start.is_some()
}

fn momentum_coast_step(state: &mut qt::CoastState, dt: f64) -> qt::CoastStep {
    momentum::coast_step(state, dt)
}
