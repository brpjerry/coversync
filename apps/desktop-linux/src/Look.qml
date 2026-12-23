// The web UI's colours and font (web/src/app.css), for what the window draws itself.
import QtQuick

QtObject {
    id: look

    // Dark only when the desktop says dark: with no preference (or no portal to ask) the page gets light, and
    // what the window draws goes with the page.
    property bool dark: Qt.styleHints.colorScheme === Qt.Dark

    readonly property color raised: dark ? "#121419" : "#ffffff"
    readonly property color surface: dark ? "#0bffffff" : "#0a000000"
    readonly property color surfaceHover: dark ? "#14ffffff" : "#12000000"
    readonly property color border: dark ? "#14ffffff" : "#14000000"
    readonly property color borderStrong: dark ? "#29ffffff" : "#29000000"
    readonly property color text: dark ? "#eef0f4" : "#14161b"
    readonly property color accent: dark ? "#9b84f5" : "#6040dd"
    readonly property color accentText: dark ? "#0a0b0e" : "#ffffff"

    // Inter, as the app's own pages have it: Latin only, other scripts use the system's fonts.
    readonly property string family: loader.status === FontLoader.Ready ? loader.name : Application.font.family
    readonly property FontLoader loader: FontLoader {
        source: "../ui/fonts/inter-latin-wght-normal.woff2"
    }
}
