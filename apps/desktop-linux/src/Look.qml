// The web UI's themes (web/src/themes.css) and font, for what the window draws itself.
import QtQuick

QtObject {
    property string theme: "default"
    // The default theme is dark only when the desktop says dark: with no preference (or no portal to ask) the
    // page gets light, and what the window draws goes with the page.
    property bool dark: Qt.styleHints.colorScheme === Qt.Dark

    readonly property var colors: ({
            "dark": {
                "page": "#0a0b0e",
                "card": "#17181c",
                "raised": "#121419",
                "surface": "#0bffffff",
                "surfaceHover": "#14ffffff",
                "border": "#14ffffff",
                "borderStrong": "#29ffffff",
                "text": "#eef0f4",
                "accent": "#9b84f5",
                "accentText": "#0a0b0e"
            },
            "light": {
                "page": "#f5f5f7",
                "card": "#ffffff",
                "raised": "#ffffff",
                "surface": "#0a000000",
                "surfaceHover": "#12000000",
                "border": "#14000000",
                "borderStrong": "#29000000",
                "text": "#14161b",
                "accent": "#6040dd",
                "accentText": "#ffffff"
            },
            "oled": {
                "page": "#000000",
                "card": "#141414",
                "raised": "#141414",
                "surface": "#14ffffff",
                "surfaceHover": "#1effffff",
                "border": "#2e2e2e",
                "borderStrong": "#4a4a4a",
                "text": "#e8e8e8",
                "accent": "#e9a2a1",
                "accentText": "#000000",
                "maxRadius": 4,
                "flat": true
            }
        })[theme !== "default" ? theme : dark ? "dark" : "light"]

    readonly property color page: colors.page
    // Under the settings page.
    readonly property color card: colors.card
    readonly property color raised: colors.raised
    readonly property color surface: colors.surface
    readonly property color surfaceHover: colors.surfaceHover
    readonly property color border: colors.border
    readonly property color borderStrong: colors.borderStrong
    readonly property color text: colors.text
    readonly property color accent: colors.accent
    readonly property color accentText: colors.accentText
    // The largest corner, and whether there are shadows.
    readonly property real maxRadius: colors.maxRadius ?? 999
    readonly property bool shadows: !colors.flat

    // Inter, as the app's own pages have it: Latin only, other scripts use the system's fonts.
    readonly property string family: loader.status === FontLoader.Ready ? loader.name : Application.font.family
    readonly property FontLoader loader: FontLoader {
        source: "../ui/fonts/inter-latin-wght-normal.woff2"
    }
}
