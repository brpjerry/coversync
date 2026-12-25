// The app's window: one web view, the app's settings page in a view of its own over it, and the little the
// window draws itself: a page's alert, confirm and prompt and the app's own questions (PageDialog.qml), a page's
// tooltips (PageTooltip.qml) and the context menu (PageMenu.qml), in the web UI's style (Look.qml).
// cpp/shell.cpp loads this, with these names set:
//   backend         what the view's signals are passed to, and the desktop's file chooser (cpp/backend.h)
//   appStoragePath  where the view keeps local storage and the like
//   appCachePath    where it keeps its HTTP cache
//   relayScript     the script that passes the app's own pages' commands on (relay.js)
//   settingsUrl     the app's settings page
// and then gives the view its first page.
import QtQuick
import QtQuick.Effects
import QtQuick.Window
import QtWebEngine

Window {
    id: window

    // The fallback page's colours (ui/fallback.css), for what shows before a page has drawn, and the settings
    // page's (ui/settings.css), for the card it's on.
    readonly property color pageColor: uiLook.dark ? "#0a0b0e" : "#f5f5f7"
    readonly property color cardColor: uiLook.dark ? "#17181c" : "#ffffff"

    width: 1280
    height: 860
    minimumWidth: 720
    minimumHeight: 480
    visible: true
    title: "coversync"
    color: pageColor

    Look {
        id: uiLook
    }

    // The web view, once there is one (see viewLoader).
    readonly property Item view: viewLoader.item
    // The settings page's address while it is up, and nothing otherwise: the app takes its pages' commands
    // only from a page the window shows (cpp/shell.cpp).
    readonly property url settingsPage: settingsPane.visible && settingsLoader.item ? settingsLoader.item.url : ""

    // The app's settings page, over the page the window is on, which stays as it is (and goes on playing).
    function openSettings() {
        // Not over a question that's waiting for its answer: the settings would take the keyboard from it.
        if (dialog.visible)
            return;
        menu.close();
        settingsPane.open();
    }
    function closeSettings() {
        settingsPane.close();
    }

    // The app's own question (whether to pair, from a link), in the dialog a page's confirm() gets. The backend
    // hears the answer, with `id`. Without `cancel` it only tells: there is one button.
    function askForApp(id, message, accept, cancel) {
        window.showDialog({
            "fromApp": true,
            "type": cancel === "" ? JavaScriptDialogRequest.DialogTypeAlert : JavaScriptDialogRequest.DialogTypeConfirm,
            "message": message,
            "defaultText": "",
            "acceptLabel": accept,
            "cancelLabel": cancel,
            "dialogAccept": function () {
                backend.answered(id, true);
            },
            "dialogReject": function () {
                backend.answered(id, false);
            }
        });
    }

    // The page's tooltip and menu, if they're up, go: nothing of the page's sits by the question.
    function showDialog(request) {
        tip.hide();
        menu.close();
        dialog.ask(request);
        // The page has answered a request to close: with a question.
        if (dialog.isLeave)
            unanswered.stop();
    }
    // The context menu for `view`, which is at `x`, `y` in the window. Always this one, never Qt's own.
    function showMenu(request, view, x, y) {
        request.accepted = true;
        // The page is out of reach while the dialog shows.
        if (dialog.visible)
            return;
        tip.hide();
        menu.ask(request, view, x + request.position.x, y + request.position.y);
    }
    // The keyboard goes back to the page the window shows.
    function focusPage() {
        (settingsPane.visible && settingsLoader.item ? settingsLoader.item : view).forceActiveFocus();
    }

    // The page is asked before the window closes, as a browser asks a tab's: it has a question of its own while
    // it's uploading (beforeunload), which shows in the dialog. `leaving` is set once it agreed, or when the app
    // is told to end (cpp/shell.cpp), which waits for no answer.
    property bool leaving: false
    onClosing: function (close) {
        if (leaving || !view)
            return;
        close.accepted = false;
        // Asked already: the page has yet to answer, or the user its question.
        if (unanswered.running || dialog.isLeave)
            return;
        // Any other question goes, as with Escape: it would keep the page's from showing.
        if (dialog.visible)
            dialog.answer(dialog.isAlert);
        closeSettings();
        view.triggerWebAction(WebEngineView.RequestClose);
        unanswered.start();
    }
    // A page that's stuck or gone gives no answer.
    Timer {
        id: unanswered

        interval: 3000
        onTriggered: window.leave()
    }
    function leave() {
        leaving = true;
        close();
    }

    // A menu is for where it was opened.
    onActiveChanged: menu.close()
    onWidthChanged: menu.close()
    onHeightChanged: menu.close()

    // The view's profile. Named, so the HTTP cache (the covers) and local storage are kept on disk.
    WebEngineProfilePrototype {
        id: prototype
        storageName: "coversync"
        persistentStoragePath: appStoragePath
        cachePath: appCachePath
        // The sign-in is kept by the app's proxy, not by the view.
        persistentCookiesPolicy: WebEngineProfile.NoPersistentCookies
        // What a page is allowed (notifications) is decided each run, by where the page is from: nothing kept
        // on disk can allow another page at the same address later.
        persistentPermissionsPolicy: WebEngineProfile.StoreInMemory
    }

    // The view is made only once the window is complete. The prototype has no profile to give before
    // that: a view declared here outright asked too soon, got none, and stayed on Qt's default profile,
    // which is off the record and keeps everything in memory only.
    Loader {
        id: viewLoader

        anchors.fill: parent
        focus: true
        active: false
        sourceComponent: viewComponent
    }
    Component.onCompleted: viewLoader.active = true

    Component {
        id: viewComponent

        WebEngineView {
            // The page's file input that the desktop's file chooser is open for.
            property var fileRequest: null

            objectName: "view"
            focus: true
            backgroundColor: window.pageColor
            // Nothing else of the view's may be set before this takes effect (so no plain values for its settings
            // here: they'd be applied first, to a view on the default profile, and changing the profile then crashes).
            profile: prototype.instance()

            onNewWindowRequested: function (request) {
                backend.openInBrowser(request.requestedUrl);
            }
            // The page has nothing against the window closing.
            onWindowCloseRequested: window.leave()
            onRenderProcessTerminated: function (terminationStatus, exitCode) {
                backend.renderTerminated(terminationStatus, exitCode);
            }
            onJavaScriptConsoleMessage: function (level, message, lineNumber, sourceID) {
                backend.consoleMessage(level, message, lineNumber, sourceID);
            }
            // A page's alert(), confirm() and prompt(): drawn here, so Enter and Escape answer them.
            onJavaScriptDialogRequested: function (request) {
                request.accepted = true;
                window.showDialog(request);
            }
            // The desktop's file chooser, when there is one; Qt's own otherwise, and for saving.
            onFileDialogRequested: function (request) {
                const multiple = request.mode === FileDialogRequest.FileModeOpenMultiple;
                const folder = request.mode === FileDialogRequest.FileModeUploadFolder;
                if (!backend.hasFileChooser || request.mode === FileDialogRequest.FileModeSave)
                    return;
                request.accepted = true;
                if (fileRequest)
                    fileRequest.dialogReject();
                fileRequest = request;
                backend.chooseFiles(multiple, folder, request.acceptedMimeTypes);
            }
            // A server's UI may show notifications, which the app hands to the desktop (cpp/notifier.h). Any other
            // page is refused, and nothing else a page asks for is decided here.
            onPermissionRequested: function (permission) {
                if (permission.permissionType !== WebEnginePermission.PermissionType.Notifications)
                    return;
                if (backend.mayNotify(permission.origin))
                    permission.grant();
                else
                    permission.deny();
            }
            // A tooltip (an element's title): drawn here, in the web UI's style. Qt's own is a pale yellow box
            // with black text, whatever the page looks like.
            onTooltipRequested: function (request) {
                request.accepted = true;
                // None over the window's dialog or menu: the page is out of reach while they show.
                if (request.type === TooltipRequest.Show && !dialog.visible && !menu.visible)
                    tip.show(request.text, request.x, request.y);
                else
                    tip.hide();
            }
            onContextMenuRequested: function (request) {
                window.showMenu(request, this, 0, 0);
            }

            Component.onCompleted: {
                // A page may put text on the clipboard (the pairing link's "Copy"); reading it stays off.
                settings.javascriptCanAccessClipboard = true;
                // A page's link to another app's scheme (mailto:, or coversync://pair, the app's own pairing
                // link) goes nowhere: Qt would hand it to the desktop, which would open that app.
                settings.unknownUrlSchemePolicy = WebEngineSettings.DisallowUnknownUrlSchemes;
                // In a script world of its own: a page's own scripts can't see it.
                userScripts.collection = [
                    {
                        name: "coversync-relay",
                        sourceCode: relayScript,
                        injectionPoint: WebEngineScript.DocumentCreation,
                        worldId: WebEngineScript.ApplicationWorld,
                        runsOnSubFrames: false
                    }
                ];
            }
        }
    }

    // The view hands light or dark to its page only along with its settings: when the desktop's preference
    // changes while the app runs, changing a setting that does nothing here (icons for touch screens) passes
    // it on.
    Connections {
        target: Qt.styleHints

        function onColorSchemeChanged() {
            view.settings.touchIconsEnabled = !view.settings.touchIconsEnabled;
        }
    }

    Connections {
        target: backend

        function onFilesChosen(files) {
            const request = view.fileRequest;
            view.fileRequest = null;
            if (!request)
                return;
            if (files.length > 0)
                request.dialogAccept(files);
            else
                request.dialogReject();
        }
    }

    // The settings page: a view of its own, made when it's opened and gone when it's closed, so the page
    // under it is never moved away from. Declared before the tooltip, the menu and the dialog, which are drawn over it.
    Shortcut {
        sequences: [StandardKey.Preferences, "Ctrl+,"]
        context: Qt.ApplicationShortcut
        onActivated: window.openSettings()
    }
    Shortcut {
        sequence: "Escape"
        enabled: settingsPane.visible && !dialog.visible && !menu.visible
        onActivated: window.closeSettings()
    }

    Item {
        id: settingsPane

        function open() {
            visible = true;
            settingsLoader.active = true;
            if (settingsLoader.item)
                settingsLoader.item.forceActiveFocus();
        }

        function close() {
            if (!visible)
                return;
            visible = false;
            // The page goes with its view: opened again, it reads everything anew.
            settingsLoader.active = false;
            tip.hide();
            menu.close();
            if (view)
                view.forceActiveFocus();
        }

        anchors.fill: parent
        visible: false

        // The page behind, dimmed and out of reach; a click on it closes the settings.
        Rectangle {
            anchors.fill: parent
            color: "#80000000"

            MouseArea {
                anchors.fill: parent
                acceptedButtons: Qt.AllButtons
                hoverEnabled: true
                onClicked: settingsPane.close()
                onWheel: function (wheel) {
                    wheel.accepted = true;
                }
            }
        }

        RectangularShadow {
            anchors.fill: settingsCard
            radius: settingsCard.radius
            offset.y: 40
            blur: 120
            spread: -30
            color: "#bf000000"
        }
        Rectangle {
            id: settingsCard

            anchors.centerIn: parent
            width: Math.min(600, parent.width - 48)
            height: Math.min(640, parent.height - 48)
            radius: 24
            color: window.cardColor
            border.color: uiLook.borderStrong

            // Keeps clicks on the card's edge from closing it.
            MouseArea {
                anchors.fill: parent
                acceptedButtons: Qt.AllButtons
            }

            Loader {
                id: settingsLoader

                anchors.fill: parent
                // Inside the card's rounded corners, which a view can't have.
                anchors.margins: 10
                active: false
                sourceComponent: settingsComponent
            }
        }
    }

    Component {
        id: settingsComponent

        WebEngineView {
            focus: true
            backgroundColor: window.cardColor
            // The same profile, set before anything else of the view's (see the view above).
            profile: prototype.instance()

            onNewWindowRequested: function (request) {
                backend.openInBrowser(request.requestedUrl);
            }
            onJavaScriptConsoleMessage: function (level, message, lineNumber, sourceID) {
                backend.consoleMessage(level, message, lineNumber, sourceID);
            }
            onJavaScriptDialogRequested: function (request) {
                request.accepted = true;
                window.showDialog(request);
            }
            onTooltipRequested: function (request) {
                request.accepted = true;
                if (request.type === TooltipRequest.Show && !dialog.visible && !menu.visible)
                    tip.show(request.text, request.x + parent.x + settingsLoader.parent.x, request.y + parent.y + settingsLoader.parent.y);
                else
                    tip.hide();
            }
            onContextMenuRequested: function (request) {
                window.showMenu(request, this, parent.x + settingsLoader.parent.x, parent.y + settingsLoader.parent.y);
            }
            // The page is the app's own and never leaves: anything else it's sent to is refused.
            onNavigationRequested: function (request) {
                if (request.url.toString().indexOf("coversync://app/") !== 0)
                    request.reject();
            }

            Component.onCompleted: {
                settings.unknownUrlSchemePolicy = WebEngineSettings.DisallowUnknownUrlSchemes;
                userScripts.collection = [
                    {
                        name: "coversync-relay",
                        sourceCode: relayScript,
                        injectionPoint: WebEngineScript.DocumentCreation,
                        worldId: WebEngineScript.ApplicationWorld,
                        runsOnSubFrames: false
                    }
                ];
                url = settingsUrl;
                forceActiveFocus();
            }
        }
    }

    // In the order they're drawn over each other.
    PageTooltip {
        id: tip

        look: uiLook
    }
    PageMenu {
        id: menu

        anchors.fill: parent
        look: uiLook
        onLinkOpened: function (link) {
            backend.openInBrowser(link);
        }
        onClosed: window.focusPage()
    }
    PageDialog {
        id: dialog

        anchors.fill: parent
        look: uiLook
        onClosed: window.focusPage()
    }
}
