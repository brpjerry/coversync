// The window's dialog: what a page's alert, confirm and prompt and the app's own questions come up in.
import QtQuick
import QtTest
import QtWebEngine
import "../../src"

Item {
    id: root

    width: 800
    height: 600

    Look {
        id: uiLook
    }
    PageDialog {
        id: dialog

        anchors.fill: parent
        look: uiLook
    }
    SignalSpy {
        id: closed

        target: dialog
        signalName: "closed"
    }

    TestCase {
        name: "PageDialog"
        when: windowShown

        // What was answered, in order: a prompt's text, true, or false.
        property var answers: []

        function request(type, more) {
            return Object.assign({
                "type": type,
                "message": "Really?",
                "defaultText": "",
                "dialogAccept": text => answers.push(type === JavaScriptDialogRequest.DialogTypePrompt ? text : true),
                "dialogReject": () => answers.push(false)
            }, more);
        }

        function init() {
            answers = [];
            closed.clear();
        }

        function cleanup() {
            dialog.request = null;
        }

        // Bugs caught: 0, False positives: 0
        function test_enter_and_escape_answer() {
            dialog.ask(request(JavaScriptDialogRequest.DialogTypeConfirm));
            verify(dialog.visible);
            keyClick(Qt.Key_Return);
            compare(answers, [true]);
            verify(!dialog.visible);
            compare(closed.count, 1);

            dialog.ask(request(JavaScriptDialogRequest.DialogTypeConfirm));
            keyClick(Qt.Key_Escape);
            compare(answers, [true, false]);

            // An alert has only its one button to press.
            dialog.ask(request(JavaScriptDialogRequest.DialogTypeAlert));
            keyClick(Qt.Key_Escape);
            compare(answers, [true, false, true]);
        }

        // Bugs caught: 0, False positives: 0
        function test_tab_reaches_every_button() {
            dialog.ask(request(JavaScriptDialogRequest.DialogTypeConfirm));
            // To Cancel, on to OK, and round to Cancel again.
            keyClick(Qt.Key_Tab);
            keyClick(Qt.Key_Tab);
            keyClick(Qt.Key_Tab);
            keyClick(Qt.Key_Space);
            compare(answers, [false]);

            // Enter presses the button the keyboard is on, not the main one.
            dialog.ask(request(JavaScriptDialogRequest.DialogTypeConfirm));
            keyClick(Qt.Key_Tab);
            keyClick(Qt.Key_Return);
            compare(answers, [false, false]);

            dialog.ask(request(JavaScriptDialogRequest.DialogTypeConfirm));
            keyClick(Qt.Key_Backtab);
            keyClick(Qt.Key_Space);
            compare(answers, [false, false, true]);
        }

        // Bugs caught: 0, False positives: 0
        function test_prompt_takes_text() {
            dialog.ask(request(JavaScriptDialogRequest.DialogTypePrompt, {
                "defaultText": "a"
            }));
            keyClick("b");
            // Through the buttons and back to the text.
            keyClick(Qt.Key_Tab);
            keyClick(Qt.Key_Tab);
            keyClick(Qt.Key_Tab);
            keyClick("c");
            keyClick(Qt.Key_Return);
            compare(answers, ["abc"]);
        }

        // Bugs caught: 0, False positives: 0
        function test_app_question_waits_and_stays() {
            const own = {
                "fromApp": true,
                "acceptLabel": "Pair",
                "cancelLabel": "Not now"
            };
            dialog.ask(request(JavaScriptDialogRequest.DialogTypeConfirm, own));
            // A key meant for the page doesn't agree to it, by the main button or from its own.
            keyClick(Qt.Key_Return);
            keyClick(Qt.Key_Backtab);
            keyClick(Qt.Key_Space);
            compare(answers, []);
            // A page's own dialog is turned away.
            const page = [];
            dialog.ask(request(JavaScriptDialogRequest.DialogTypeAlert, {
                "dialogReject": () => page.push(false)
            }));
            compare(page, [false]);
            compare(dialog.request.acceptLabel, "Pair");

            dialog.shownAt -= 1000;
            keyClick(Qt.Key_Return);
            compare(answers, [true]);

            // Turning it down needs no wait.
            dialog.ask(request(JavaScriptDialogRequest.DialogTypeConfirm, own));
            keyClick(Qt.Key_Escape);
            compare(answers, [true, false]);
        }
    }
}
