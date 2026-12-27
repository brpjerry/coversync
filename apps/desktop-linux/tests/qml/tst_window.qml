// The window with a page in it: closing it, and choosing files for the page.
import QtQuick
import QtTest

Item {
    id: root

    // What cpp/shell.cpp gives window.qml.
    readonly property var backend: stub
    readonly property string appStoragePath: ""
    readonly property string appCachePath: ""
    readonly property url settingsUrl: "about:blank"

    width: 100
    height: 100

    QtObject {
        id: stub

        property bool hasFileChooser: true
        // What the desktop's chooser is asked for, and answers.
        property var asked: null
        property var files: []
        signal filesChosen(var files)
        function chooseFiles(multiple, folder, accepted) {
            asked = { multiple, folder };
            filesChosen(files);
        }
        function consoleMessage(level, message, line, source) {}
        function renderTerminated(status, code) {}
        function openInBrowser(url) {}
        function answered(id, yes) {}
    }

    TestCase {
        id: test

        property var win: null
        readonly property string asks: "addEventListener('beforeunload', e => e.preventDefault());"

        // The window, showing a page with `script`, which has been clicked.
        function open(script) {
            const component = Qt.createComponent("../../src/window.qml");
            compare(component.status, Component.Ready, component.errorString());
            win = component.createObject(root);
            tryVerify(() => win.view !== null, 10000);
            win.view.loadHtml("<title>page</title><body style='height:100vh'><script>onclick = () => document.title = 'clicked';" + script + "</script>");
            tryCompare(win.view, "title", "page", 20000);
            // A page nobody has touched may not ask anything.
            tryVerify(() => {
                mouseClick(win.view, 200, 200);
                return win.view.title !== "page";
            }, 10000);
        }
        function question() {
            return Array.from(win.contentItem.children).find(item => item.isLeave !== undefined);
        }
        function cleanup() {
            if (win) {
                win.leaving = true;
                win.close();
                win.destroy();
                win = null;
            }
        }

        name: "Window"
        when: windowShown

        // Bugs caught: 0, False positives: 0
        function test_a_page_with_no_question_lets_the_window_close() {
            open("");
            win.close();
            tryCompare(win, "visible", false, 2500);
        }

        // Bugs caught: 0, False positives: 0
        function test_the_pages_question_is_answered_before_the_window_closes() {
            open(asks);
            win.close();
            tryVerify(() => question().isLeave, 2500);
            question().answer(false);
            // Longer than a page that gives no answer is waited for.
            wait(3500);
            verify(win.visible, "stayed");
            win.close();
            tryVerify(() => question().isLeave, 2500);
            question().answer(true);
            tryCompare(win, "visible", false, 2500);
        }

        // Bugs caught: 0, False positives: 0
        function test_a_stuck_page_does_not_keep_the_window_open() {
            open(asks);
            win.view.runJavaScript("for (;;);");
            wait(200);
            // However often it's asked to.
            for (let i = 0; i < 5; i++) {
                win.close();
                wait(1000);
            }
            compare(win.visible, false);
        }

        // Bugs caught: 0, False positives: 0
        function test_another_question_makes_way_for_the_pages() {
            open(asks);
            win.askForApp("1", "Pair with this server?", "Pair", "Cancel");
            verify(question().visible);
            win.close();
            tryVerify(() => question().isLeave, 2500);
        }

        // Their page doesn't listen for it: only the window does.
        // Bugs caught: 0, False positives: 0
        function test_escape_closes_the_settings() {
            open("");
            win.requestActivate();
            tryVerify(() => win.active);
            win.openSettings();
            verify(win.settingsPage.toString() !== "");
            const keys = Qt.createQmlObject("import QtTest; TestEvent {}", win.contentItem);
            keys.keyClick(Qt.Key_Escape, Qt.NoModifier, -1);
            tryCompare(win, "settingsPage", "");
            verify(win.view.activeFocus);
        }

        // Bugs caught: 0, False positives: 0
        function test_a_folder_chosen_for_the_page_gives_it_the_files_inside() {
            const here = decodeURIComponent(Qt.resolvedUrl(".").toString().replace("file://", "").replace(/\/$/, ""));
            stub.files = [here];
            open(`const input = document.createElement('input');
                input.type = 'file';
                input.webkitdirectory = true;
                input.onchange = () => document.title = Array.from(input.files, f => f.webkitRelativePath).sort().join();
                onclick = () => input.click();`);
            tryVerify(() => win.view.title.split(",").includes("qml/tst_window.qml"), 5000, win.view.title);
            compare(stub.asked.folder, true);
        }
    }
}
