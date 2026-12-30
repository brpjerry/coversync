// A page's tooltip, by the pointer, until the page takes it back or a while has passed.
import QtQuick
import QtQuick.Effects

Rectangle {
    id: tip

    required property Look look

    // Below the pointer and a little right of it, as tooltips sit, and kept inside the window.
    function show(text, x, y) {
        tipText.text = text;
        tip.x = Math.max(8, Math.min(x + 12, parent.width - width - 8));
        const below = y + 22;
        tip.y = below + height + 8 <= parent.height ? below : Math.max(8, y - height - 10);
        visible = text !== "";
        tipTimer.restart();
    }

    function hide() {
        visible = false;
        tipTimer.stop();
    }

    visible: false
    width: Math.min(tipText.implicitWidth, 360) + 20
    height: tipText.height + 12
    radius: Math.min(9, look.maxRadius)
    color: look.raised
    border.color: look.borderStrong
    Accessible.role: Accessible.ToolTip
    Accessible.name: tipText.text

    RectangularShadow {
        visible: tip.look.shadows
        anchors.fill: parent
        z: -1
        radius: tip.radius
        offset.y: 6
        blur: 18
        spread: -4
        color: "#80000000"
    }
    LookText {
        id: tipText

        x: 10
        y: 6
        look: tip.look
        width: Math.min(implicitWidth, 360)
        wrapMode: Text.Wrap
        // A title can be as long as the page likes (a tag's whole value).
        maximumLineCount: 12
        elide: Text.ElideRight
        font.pixelSize: 13
    }
    Timer {
        id: tipTimer

        interval: 8000
        onTriggered: tip.hide()
    }
}
