// The web UI's button (.btn in web/src/app.css).
import QtQuick

Rectangle {
    id: button

    required property Look look
    property alias text: label.text
    property bool primary: false
    signal clicked

    width: label.implicitWidth + 32
    height: 38
    radius: Math.min(height / 2, look.maxRadius)
    color: {
        if (primary)
            return area.containsMouse ? Qt.tint(look.accent, "#1fffffff") : look.accent;
        return area.containsMouse ? look.surfaceHover : look.surface;
    }
    border.color: primary ? "transparent" : area.containsMouse ? look.borderStrong : look.border
    scale: area.pressed ? 0.97 : 1

    Accessible.role: Accessible.Button
    Accessible.name: text
    Accessible.focusable: true
    Accessible.onPressAction: clicked()
    Keys.onReturnPressed: clicked()
    Keys.onEnterPressed: clicked()
    Keys.onSpacePressed: clicked()

    // Where the keyboard is.
    Rectangle {
        anchors.fill: parent
        anchors.margins: -4
        radius: Math.min(height / 2, button.look.maxRadius)
        visible: button.activeFocus
        color: "transparent"
        border.width: 2
        border.color: button.look.accent
    }
    LookText {
        id: label

        anchors.centerIn: parent
        look: button.look
        color: button.primary ? look.accentText : look.text
        weight: 560
    }
    MouseArea {
        id: area

        anchors.fill: parent
        hoverEnabled: true
        onClicked: button.clicked()
    }
}
