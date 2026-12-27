//! Compiles the Qt side of the app (`cpp/`) and the bridge between it and
//! the Rust side (`src/ffi.rs`), against the system's Qt 6.

use cxx_qt_build::{CxxQtBuilder, QResource, QResources};

fn main() {
    CxxQtBuilder::new()
        .qt_module("DBus")
        .qt_module("Gui")
        .qt_module("Network")
        .qt_module("Qml")
        .qt_module("Quick")
        .qt_module("WebEngineCore")
        .qt_module("WebEngineQuick")
        .file("src/ffi.rs")
        .include_dir("cpp")
        // A header: moc runs over it.
        .cpp_file("cpp/backend.h")
        .cpp_file("cpp/backend.cpp")
        .cpp_file("cpp/momentum.cpp")
        .cpp_file("cpp/notifier.h")
        .cpp_file("cpp/notifier.cpp")
        .cpp_file("cpp/pages.cpp")
        .cpp_file("cpp/shell.cpp")
        // As in the source tree, so that the window's files find each other and the font from both.
        .qrc_resources(
            QResources::new().resource(QResource::new().prefix("/app").files([
                "src/Look.qml",
                "src/LookText.qml",
                "src/PageDialog.qml",
                "src/PageMenu.qml",
                "src/PageTooltip.qml",
                "src/PillButton.qml",
                "src/error.qml",
                "src/window.qml",
                "ui/fonts/inter-latin-wght-normal.woff2",
            ])),
        )
        .build();
    // cxx-qt-build watches what it compiles; the headers those include are ours to name.
    for file in ["momentum.h", "pages.h", "shell.h"] {
        println!("cargo:rerun-if-changed=cpp/{file}");
    }
}
