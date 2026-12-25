//! Runs the tests of the window and what it draws itself (`tests/qml/`) with
//! Qt's own test runner, without a display.

use std::process::Command;

// Bugs caught: 0, False positives: 0
#[test]
fn what_the_window_draws_works() {
    let here = env!("CARGO_MANIFEST_DIR");
    // The one build.rs finds Qt through.
    let qmakes = std::env::var("QMAKE").map_or_else(
        |_| vec!["qmake6".to_owned(), "qmake".to_owned()],
        |set| vec![set],
    );
    let found = qmakes
        .iter()
        .find_map(|qmake| {
            let mut query = Command::new(qmake);
            query.args(["-query", "QT_HOST_BINS"]).output().ok()
        })
        .unwrap_or_else(|| panic!("couldn't run {}", qmakes.join(" or ")));
    assert!(
        found.status.success(),
        "qmake failed: {}",
        String::from_utf8_lossy(&found.stderr)
    );
    let bins = String::from_utf8(found.stdout).expect("a path");
    let home = tempfile::tempdir().expect("a temporary folder");
    let ran = Command::new(format!("{}/qmltestrunner", bins.trim()))
        .args(["-input", &format!("{here}/tests/qml")])
        .env("QT_QPA_PLATFORM", "offscreen")
        .env("QT_QUICK_BACKEND", "software")
        // Chromium's sandbox doesn't start for root, which CI runs as. The
        // only pages shown are the tests' own.
        .env("QTWEBENGINE_DISABLE_SANDBOX", "1")
        .env("QTWEBENGINE_CHROMIUM_FLAGS", "--disable-gpu")
        .env("HOME", home.path())
        .env_remove("XDG_CACHE_HOME")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_DATA_HOME")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .output()
        .expect("qmltestrunner, which comes with Qt Quick");
    assert!(
        ran.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&ran.stdout),
        String::from_utf8_lossy(&ran.stderr)
    );
}
