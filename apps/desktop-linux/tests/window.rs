//! Runs the tests of what the window draws itself (`tests/qml/`) with Qt's
//! own test runner, without a display.

use std::process::Command;

// Bugs caught: 0, False positives: 0
#[test]
fn what_the_window_draws_works() {
    let here = env!("CARGO_MANIFEST_DIR");
    // The one build.rs finds Qt through.
    let qmake = std::env::var("QMAKE").unwrap_or_else(|_| "qmake6".to_owned());
    let found = Command::new(&qmake)
        .args(["-query", "QT_HOST_BINS"])
        .output()
        .unwrap_or_else(|error| panic!("couldn't run {qmake}: {error}"));
    let bins = String::from_utf8(found.stdout).expect("a path");
    let home = tempfile::tempdir().expect("a temporary folder");
    let ran = Command::new(format!("{}/qmltestrunner", bins.trim()))
        .args(["-input", &format!("{here}/tests/qml")])
        .env("QT_QPA_PLATFORM", "offscreen")
        .env("QT_QUICK_BACKEND", "software")
        .env("HOME", home.path())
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
