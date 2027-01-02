//! The app's own pages, at `coversync://app/`: the fallback page and the
//! settings page, built into the binary from `ui/`.
//!
//! The window serves them (`cpp/pages.cpp`), under a scheme registered as
//! local, so a server's pages can't load or link to it, and as secure and
//! CORS-enabled, which module scripts need. The pages' commands
//! travel the same way: a POST to [`BRIDGE`] (see [`crate::bridge`]).
//!
//! The scheme has a second use, apart from the window: a pairing link
//! (`coversync://pair?…`), which the desktop hands to the app as a launch's
//! argument (see [`coversync_desktop_core::PairLink`]). Nothing is served
//! there, and no page can open one: only `coversync://app/` has pages.

pub const SCHEME: &str = "coversync";
/// The fallback page.
pub const FALLBACK: &str = "coversync://app/index.html";
/// The settings page, which the window shows over the page it's on.
pub const SETTINGS: &str = "coversync://app/settings.html";
/// The origin of the app's pages.
pub const ORIGIN: &str = "coversync://app";
/// Where the app's own pages send their commands.
pub const BRIDGE: &str = "coversync://app/__bridge";

/// Nothing but the pages' own files; `connect-src` is for their commands,
/// which are fetches to the pages' own origin.
pub const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; \
                       font-src 'self'; connect-src 'self'; base-uri 'none'; form-action 'none'; \
                       frame-ancestors 'none'";

/// A file under `coversync://app/`.
pub struct Page {
    pub path: &'static str,
    pub content_type: &'static str,
    body: &'static [u8],
}

macro_rules! ui {
    ($path:literal, $type:literal) => {
        Page {
            path: concat!("/", $path),
            content_type: $type,
            body: include_bytes!(concat!("../ui/", $path)),
        }
    };
}

/// The web UI's themes, which the app's pages have too.
const THEMES: &str = include_str!("../../../web/src/themes.css");

const PAGES: &[Page] = &[
    Page {
        path: "/themes.css",
        content_type: "text/css; charset=utf-8",
        body: THEMES.as_bytes(),
    },
    ui!("index.html", "text/html; charset=utf-8"),
    ui!("fallback.css", "text/css; charset=utf-8"),
    ui!("fallback.js", "text/javascript; charset=utf-8"),
    ui!("bridge.js", "text/javascript; charset=utf-8"),
    ui!("settings.html", "text/html; charset=utf-8"),
    ui!("settings.css", "text/css; charset=utf-8"),
    ui!("settings.js", "text/javascript; charset=utf-8"),
    ui!("logo.svg", "image/svg+xml"),
    ui!("fonts/inter-latin-wght-normal.woff2", "font/woff2"),
];

/// The page at `path` (a URL's path: `/index.html`).
pub fn find(path: &str) -> Option<&'static Page> {
    PAGES.iter().find(|page| page.path == path)
}

impl Page {
    /// Its bytes, with `theme` set if it's a page.
    pub fn body(&self, theme: &str) -> Vec<u8> {
        if !self.content_type.starts_with("text/html") {
            return self.body.to_vec();
        }
        String::from_utf8_lossy(self.body)
            .replace(DEFAULT_THEME, &format!("data-theme=\"{theme}\""))
            .into_bytes()
    }
}

/// On the pages' `<html>`.
const DEFAULT_THEME: &str = "data-theme=\"default\"";

/// Whether this version of the app has the theme `name`: a server's UI can be newer.
pub fn has_theme(name: &str) -> bool {
    THEMES.contains(&format!("[data-theme='{name}']"))
}

/// Whether `uri` is one of the app's own pages.
pub fn is_app_page(uri: &str) -> bool {
    uri.starts_with("coversync://app/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_pages_by_their_paths() {
        assert_eq!(
            find("/logo.svg").map(|page| page.content_type),
            Some("image/svg+xml")
        );
        assert!(
            find("/__bridge").is_none(),
            "the commands' address is no file"
        );
        assert!(find("/../Cargo.toml").is_none());
        assert!(find("index.html").is_none());
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn has_every_file_the_pages_load() {
        for page in PAGES
            .iter()
            .filter(|page| page.content_type.starts_with("text/"))
        {
            let text = std::str::from_utf8(page.body).unwrap();
            for (before, quote) in [
                ("src=\"", '"'),
                ("href=\"", '"'),
                ("from './", '\''),
                ("url('", '\''),
            ] {
                for rest in text.split(before).skip(1) {
                    let name = rest.split(quote).next().unwrap();
                    assert!(find(&format!("/{name}")).is_some(), "{}: {name}", page.path);
                }
            }
        }
        for (url, script) in [(FALLBACK, "fallback.js"), (SETTINGS, "settings.js")] {
            assert!(is_app_page(url), "{url}");
            let page = find(url.strip_prefix(ORIGIN).unwrap()).unwrap();
            let html = std::str::from_utf8(page.body).unwrap();
            assert!(html.contains(&format!("src=\"{script}\"")), "{url}");
        }
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn the_app_has_the_web_uis_themes() {
        assert!(has_theme("default") && has_theme("oled") && !has_theme("gone"));
        for path in ["/index.html", "/settings.html"] {
            let page = String::from_utf8(find(path).unwrap().body("oled")).unwrap();
            assert!(page.contains("<html lang=\"en\" data-theme=\"oled\">"));
            assert!(page.contains("themes.css"));
        }
    }
}
