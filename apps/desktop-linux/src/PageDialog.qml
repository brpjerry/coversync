// A page's alert() or confirm(), or a question of the app's own, over the page until it's answered.
// It looks as the web UI's dialogs do.
import QtQuick
import QtQuick.Effects
import QtWebEngine

Item {
    id: dialog

    required property Look look
    // A page's request (a JavaScriptDialogRequest), or the app's (see window.qml's askForApp), which has the
    // same parts.
    property var request: null
    // When it came up. The app's question can't be agreed to in its first second: a key or a click meant for
    // the page mustn't answer it.
    property double shownAt: 0
    readonly property bool fromApp: request !== null && request.fromApp === true
    readonly property int kind: request ? request.type : -1
    readonly property bool isAlert: kind === JavaScriptDialogRequest.DialogTypeAlert
    readonly property bool isLeave: kind === JavaScriptDialogRequest.DialogTypeBeforeUnload

    // It's answered, and the page behind can have the keyboard back.
    signal closed

    function ask(asked) {
        // A page can't put a dialog of its own in place of the app's question.
        if (fromApp && asked.fromApp !== true) {
            asked.dialogReject();
            return;
        }
        if (request)
            request.dialogReject();
        request = asked;
        shownAt = Date.now();
        card.forceActiveFocus();
    }

    function answer(accept) {
        if (accept && fromApp && !isAlert && Date.now() - shownAt < 1000)
            return;
        const asked = request;
        request = null;
        if (!asked)
            return;
        if (accept)
            asked.dialogAccept();
        else
            asked.dialogReject();
        closed();
    }

    // Tab goes round the dialog's buttons.
    function moveFocus(by) {
        const stops = [cancelButton, acceptButton].filter(item => item.visible);
        const at = stops.findIndex(item => item.activeFocus);
        const to = at < 0 ? (by > 0 ? 0 : stops.length - 1) : (at + by + stops.length) % stops.length;
        stops[to].forceActiveFocus();
    }

    visible: request !== null

    // The page behind, dimmed and out of reach.
    Rectangle {
        anchors.fill: parent
        color: "#80000000"

        MouseArea {
            anchors.fill: parent
            acceptedButtons: Qt.AllButtons
            hoverEnabled: true
            // A handler, even an empty one, keeps the wheel from the page.
            onWheel: {}
        }
    }

    RectangularShadow {
        visible: dialog.look.shadows
        anchors.fill: card
        radius: card.radius
        offset.y: 40
        blur: 120
        spread: -30
        color: "#bf000000"
    }
    Rectangle {
        id: card

        anchors.centerIn: parent
        width: Math.min(440, parent.width - 48)
        height: column.implicitHeight + 48
        radius: Math.min(24, dialog.look.maxRadius)
        color: dialog.look.raised
        border.color: dialog.look.borderStrong
        Accessible.role: Accessible.AlertMessage
        Accessible.name: message.text
        // What the buttons leave: Enter and Escape answer wherever the keyboard is.
        Keys.onPressed: function (event) {
            if (event.key === Qt.Key_Return || event.key === Qt.Key_Enter)
                dialog.answer(true);
            else if (event.key === Qt.Key_Escape)
                dialog.answer(dialog.isAlert);
            else if (event.key === Qt.Key_Tab)
                dialog.moveFocus(1);
            else if (event.key === Qt.Key_Backtab)
                dialog.moveFocus(-1);
            event.accepted = true;
        }

        Column {
            id: column

            x: 24
            y: 24
            width: parent.width - 48
            spacing: 20

            LookText {
                id: message

                width: parent.width
                look: dialog.look
                text: {
                    if (!dialog.request)
                        return "";
                    if (dialog.request.message !== "")
                        return dialog.request.message;
                    return dialog.isLeave ? "Leave this page? Changes you made may not be saved." : "";
                }
                wrapMode: Text.Wrap
                font.pixelSize: 15
                lineHeight: 1.2
            }

            Row {
                anchors.right: parent.right
                spacing: 8

                PillButton {
                    id: cancelButton

                    look: dialog.look
                    visible: !dialog.isAlert
                    text: dialog.fromApp ? dialog.request.cancelLabel : dialog.isLeave ? "Stay" : "Cancel"
                    onClicked: dialog.answer(false)
                }
                PillButton {
                    id: acceptButton

                    look: dialog.look
                    text: dialog.fromApp ? dialog.request.acceptLabel : dialog.isLeave ? "Leave" : "OK"
                    primary: true
                    onClicked: dialog.answer(true)
                }
            }
        }
    }
}
