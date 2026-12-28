// The window for a launch that can't open the app's own (show_error in cpp/shell.cpp, which sets errorMessage).
import QtQuick

Window {
    id: window

    width: 460
    height: message.implicitHeight + closeButton.height + 72
    minimumWidth: width
    maximumWidth: width
    visible: true
    title: "coversync"
    color: uiLook.raised

    Look {
        id: uiLook
    }
    Shortcut {
        sequences: ["Escape", "Return", "Enter"]
        onActivated: window.close()
    }
    LookText {
        id: message

        x: 24
        y: 24
        width: parent.width - 48
        look: uiLook
        text: errorMessage
        wrapMode: Text.Wrap
        font.pixelSize: 15
        lineHeight: 1.2
    }
    PillButton {
        id: closeButton

        anchors.right: message.right
        anchors.top: message.bottom
        anchors.topMargin: 24
        look: uiLook
        text: "Close"
        primary: true
        onClicked: window.close()
    }
}
