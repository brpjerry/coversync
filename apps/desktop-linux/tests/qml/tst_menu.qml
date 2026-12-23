// The window's context menu: what it offers for a page's request, and what each entry does.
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
    PageMenu {
        id: menu

        anchors.fill: parent
        look: uiLook
    }
    SignalSpy {
        id: opened

        target: menu
        signalName: "linkOpened"
    }
    SignalSpy {
        id: closed

        target: menu
        signalName: "closed"
    }

    TestCase {
        name: "PageMenu"
        when: windowShown

        readonly property int all: ContextMenuRequest.CanUndo | ContextMenuRequest.CanRedo | ContextMenuRequest.CanCut | ContextMenuRequest.CanCopy | ContextMenuRequest.CanPaste | ContextMenuRequest.CanDelete | ContextMenuRequest.CanSelectAll
        // The view's actions that were run.
        property var ran: []
        readonly property var view: ({
                "triggerWebAction": action => ran.push(action)
            })

        function request(more) {
            return Object.assign({
                "linkUrl": Qt.url(""),
                "selectedText": "",
                "isContentEditable": false,
                "editFlags": all
            }, more);
        }

        // What the menu offers, with "-" for the line between groups.
        function offered() {
            return menu.visible ? menu.entries.map(entry => entry ? entry.text : "-") : [];
        }

        // Opens the menu for `asked` and chooses `text` in it with the keyboard.
        function choose(asked, text) {
            menu.ask(asked, view, 10, 10);
            const steps = menu.entries.filter(entry => entry).findIndex(entry => entry.text === text);
            verify(steps >= 0, text);
            for (let i = 0; i <= steps; i++)
                keyClick(Qt.Key_Down);
            keyClick(Qt.Key_Return);
            verify(!menu.visible);
        }

        function init() {
            ran = [];
            opened.clear();
            closed.clear();
        }

        function cleanup() {
            menu.close();
        }

        // Bugs caught: 0, False positives: 0
        function test_offers_what_can_be_done() {
            menu.ask(request(), view, 10, 10);
            compare(offered(), []);

            menu.ask(request({
                "selectedText": "words"
            }), view, 10, 10);
            compare(offered(), ["Copy", "Select all"]);

            menu.ask(request({
                "isContentEditable": true,
                "selectedText": "words"
            }), view, 10, 10);
            compare(offered(), ["Undo", "Redo", "-", "Cut", "Copy", "Paste", "Select all"]);

            menu.ask(request({
                "isContentEditable": true,
                "editFlags": ContextMenuRequest.CanPaste
            }), view, 10, 10);
            compare(offered(), ["Paste"]);

            // Asked for with the keyboard in a field out of sight: its selected text isn't told.
            menu.ask(request({
                "isContentEditable": true,
                "editFlags": ContextMenuRequest.CanCut | ContextMenuRequest.CanCopy
            }), view, 10, 10);
            compare(offered(), ["Cut", "Copy"]);

            menu.ask(request({
                "linkUrl": Qt.url("https://example.com/a"),
                "selectedText": "words"
            }), view, 10, 10);
            compare(offered(), ["Open link in browser", "Copy link address", "-", "Copy", "Select all"]);

            // The browser is given web addresses only.
            menu.ask(request({
                "linkUrl": Qt.url("mailto:a@example.com")
            }), view, 10, 10);
            compare(offered(), ["Copy link address"]);
        }

        // Bugs caught: 0, False positives: 0
        function test_every_entry_does_what_it_says() {
            const text = request({
                "isContentEditable": true,
                "selectedText": "words"
            });
            const link = request({
                "linkUrl": Qt.url("https://example.com/a")
            });
            choose(text, "Undo");
            choose(text, "Redo");
            choose(text, "Cut");
            choose(text, "Copy");
            choose(text, "Paste");
            choose(text, "Select all");
            choose(link, "Copy link address");
            compare(ran, [WebEngineView.Undo, WebEngineView.Redo, WebEngineView.Cut, WebEngineView.Copy, WebEngineView.Paste, WebEngineView.SelectAll, WebEngineView.CopyLinkToClipboard]);

            choose(link, "Open link in browser");
            compare(opened.count, 1);
            compare(opened.signalArguments[0][0].toString(), "https://example.com/a");
        }

        // Bugs caught: 0, False positives: 0
        function test_keyboard_goes_round_and_leaves() {
            const text = request({
                "isContentEditable": true,
                "selectedText": "words"
            });
            menu.ask(text, view, 10, 10);
            // The last one first, then round to the first, over the line and back.
            keyClick(Qt.Key_Up);
            compare(menu.entries[menu.current].text, "Select all");
            keyClick(Qt.Key_Down);
            compare(menu.entries[menu.current].text, "Undo");
            keyClick(Qt.Key_Down);
            keyClick(Qt.Key_Down);
            compare(menu.entries[menu.current].text, "Cut");
            keyClick(Qt.Key_Up);
            compare(menu.entries[menu.current].text, "Redo");
            keyClick(Qt.Key_End);
            compare(menu.entries[menu.current].text, "Select all");
            keyClick(Qt.Key_Home);
            compare(menu.entries[menu.current].text, "Undo");

            keyClick(Qt.Key_Escape);
            verify(!menu.visible);
            compare(closed.count, 1);
            compare(ran, []);

            for (const key of [Qt.Key_Tab, Qt.Key_Backtab]) {
                menu.ask(text, view, 10, 10);
                keyClick(key);
                verify(!menu.visible);
            }
            // With nothing picked out, there's nothing to do yet.
            menu.ask(text, view, 10, 10);
            keyClick(Qt.Key_Return);
            keyClick(Qt.Key_Space);
            verify(menu.visible);
            keyClick(Qt.Key_Down);
            keyClick(Qt.Key_Space);
            compare(ran, [WebEngineView.Undo]);
        }

        // Bugs caught: 0, False positives: 0
        function test_pointer() {
            const text = request({
                "selectedText": "words"
            });
            menu.ask(text, view, 100, 100);
            // Inside the menu's edge, on its first entry.
            mouseClick(menu, 150, 124);
            compare(ran, [WebEngineView.Copy]);

            // Anywhere else only closes it.
            menu.ask(text, view, 100, 100);
            mouseClick(menu, 600, 500);
            verify(!menu.visible);
            compare(ran, [WebEngineView.Copy]);

            // By the window's far corner it opens to the other side of the pointer.
            menu.ask(text, view, 790, 590);
            mouseClick(menu, 700, 560);
            compare(ran, [WebEngineView.Copy, WebEngineView.SelectAll]);

            // A click on its own edge isn't one outside it.
            menu.ask(text, view, 100, 100);
            mouseClick(menu, 103, 103);
            verify(menu.visible);
            menu.close();
        }

        // Bugs caught: 0, False positives: 0
        function test_stays_inside_the_window() {
            // The keyboard asks for it where the text is, which can be scrolled out of sight.
            const text = request({
                "selectedText": "words"
            });
            menu.ask(text, view, -50, 2);
            mouseClick(menu, 220, 47);
            compare(ran, [WebEngineView.Copy]);
            menu.ask(text, view, 2000, 2000);
            mouseClick(menu, 700, 540);
            compare(ran, [WebEngineView.Copy, WebEngineView.Copy]);
        }
    }
}
