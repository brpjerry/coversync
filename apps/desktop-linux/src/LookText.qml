// Text in the web UI's font.
import QtQuick

Text {
    required property Look look
    property int weight: 400

    color: look.text
    // As written: what a page, a link or a title says is never markup (which could also fetch an image).
    textFormat: Text.PlainText
    font.family: look.family
    font.pixelSize: 14
    font.weight: weight
    // The font is one file with every weight in it, which Qt takes from it only when told so.
    font.variableAxes: ({
            "wght": weight
        })
}
