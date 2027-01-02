// The context menu, as the web UI's own menus look (ContextMenu.svelte): only what can be done where it was
// asked for, with text to edit or copy and with links. It fills the window while it's open, so a click
// anywhere else closes it and does nothing more.
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Effects
import QtWebEngine

Item {
    id: menu

    required property Look look
    // Each entry's text and what it does, or null for a line between groups.
    property var entries: []
    // The entry under the pointer or the keyboard, -1 for none.
    property int current: -1

    // The user's way to open a link: there's one window, so in the browser.
    signal linkOpened(url link)
    // It's gone, before what was chosen happens.
    signal closed

    // Opens it at `x`, `y` for a `view`'s request, if there's anything to offer.
    function ask(request, view, x, y) {
        const can = flag => (request.editFlags & flag) !== 0;
        const action = (text, name) => ({
                    "text": text,
                    "run": () => view.triggerWebAction(name)
                });
        const link = request.linkUrl;
        const links = [], history = [], edits = [];
        if (/^https?:/i.test(link.toString()))
            links.push({
                "text": "Open link in browser",
                "run": () => menu.linkOpened(link)
            });
        if (link.toString() !== "")
            links.push(action("Copy link address", WebEngineView.CopyLinkToClipboard));
        if (request.isContentEditable) {
            if (can(ContextMenuRequest.CanUndo))
                history.push(action("Undo", WebEngineView.Undo));
            if (can(ContextMenuRequest.CanRedo))
                history.push(action("Redo", WebEngineView.Redo));
            if (can(ContextMenuRequest.CanCut))
                edits.push(action("Cut", WebEngineView.Cut));
        }
        // A field scrolled out of sight doesn't say what's selected in it, only that it can be copied.
        if ((request.isContentEditable || request.selectedText !== "") && can(ContextMenuRequest.CanCopy))
            edits.push(action("Copy", WebEngineView.Copy));
        if (request.isContentEditable && can(ContextMenuRequest.CanPaste))
            edits.push(action("Paste", WebEngineView.Paste));
        if ((request.isContentEditable || request.selectedText !== "") && can(ContextMenuRequest.CanSelectAll))
            edits.push(action("Select all", WebEngineView.SelectAll));

        const all = [];
        for (const group of [links, history, edits]) {
            if (group.length === 0)
                continue;
            if (all.length > 0)
                all.push(null);
            all.push(...group);
        }
        if (all.length === 0)
            return;
        entries = all;
        current = -1;
        // To the other side of `x`, `y` where there's no room, and inside the window even if they aren't: the
        // keyboard asks where the text is, which can be scrolled out of sight.
        const place = (at, size, room) => Math.max(8, Math.min(at + size > room - 8 ? at - size : at, room - size - 8));
        card.x = place(x, card.width, width);
        card.y = place(y, card.height, height);
        visible = true;
        forceActiveFocus();
    }

    function close() {
        if (!visible)
            return;
        visible = false;
        closed();
    }

    function choose(index) {
        const entry = entries[index];
        if (!entry)
            return;
        close();
        entry.run();
    }

    // To the next entry `by` steps from `from`, around the ends and over the lines.
    function move(from, by) {
        const count = entries.length;
        let to = (from + by + count) % count;
        while (!entries[to])
            to = (to + by + count) % count;
        current = to;
    }

    visible: false
    Accessible.role: Accessible.PopupMenu
    Keys.onPressed: function (event) {
        if (event.key === Qt.Key_Down)
            move(current, 1);
        else if (event.key === Qt.Key_Up)
            move(Math.max(current, 0), -1);
        else if (event.key === Qt.Key_Home)
            move(-1, 1);
        else if (event.key === Qt.Key_End)
            move(0, -1);
        else if (event.key === Qt.Key_Return || event.key === Qt.Key_Enter || event.key === Qt.Key_Space)
            choose(current);
        else if (event.key === Qt.Key_Escape || event.key === Qt.Key_Tab || event.key === Qt.Key_Backtab)
            close();
        event.accepted = true;
    }

    MouseArea {
        anchors.fill: parent
        acceptedButtons: Qt.AllButtons
        hoverEnabled: true
        onPressed: menu.close()
        onWheel: menu.close()
    }

    Rectangle {
        id: card

        width: 220
        height: rows.height + 12
        radius: Math.min(14, menu.look.maxRadius)
        color: menu.look.raised
        border.color: menu.look.borderStrong

        RectangularShadow {
            visible: menu.look.shadows
            anchors.fill: parent
            z: -1
            radius: card.radius
            offset.y: 18
            blur: 50
            spread: -12
            color: "#99000000"
        }
        RectangularShadow {
            visible: menu.look.shadows
            anchors.fill: parent
            z: -1
            radius: card.radius
            offset.y: 2
            blur: 6
            color: "#4d000000"
        }
        // Keeps clicks on the card's edge from closing it.
        MouseArea {
            anchors.fill: parent
            acceptedButtons: Qt.AllButtons
        }

        Item {
            id: rows

            x: 6
            y: 6
            width: parent.width - 12
            height: menu.entries.reduce((sum, entry) => sum + (entry ? 36 : 11), 0)

            Repeater {
                model: menu.entries.length

                Rectangle {
                    id: row

                    required property int index
                    readonly property var entry: menu.entries[index] ?? null

                    y: menu.entries.slice(0, index).reduce((sum, before) => sum + (before ? 36 : 11), 0)
                    width: rows.width
                    height: entry ? 36 : 11
                    radius: Math.min(9, menu.look.maxRadius)
                    color: entry && menu.current === index ? menu.look.surfaceHover : "transparent"
                    Accessible.role: entry ? Accessible.MenuItem : Accessible.Separator
                    Accessible.name: entry ? entry.text : ""
                    Accessible.focused: menu.current === index
                    Accessible.onPressAction: menu.choose(index)

                    Rectangle {
                        visible: !row.entry
                        x: 6
                        y: 5
                        width: parent.width - 12
                        height: 1
                        color: menu.look.border
                    }
                    LookText {
                        x: 10
                        anchors.verticalCenter: parent.verticalCenter
                        look: menu.look
                        text: row.entry ? row.entry.text : ""
                    }
                    MouseArea {
                        anchors.fill: parent
                        enabled: row.entry !== null
                        hoverEnabled: true
                        onPositionChanged: menu.current = row.index
                        onExited: {
                            if (menu.current === row.index)
                                menu.current = -1;
                        }
                        onClicked: menu.choose(row.index)
                    }
                }
            }
        }
    }
}
