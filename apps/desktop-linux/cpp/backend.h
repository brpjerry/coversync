// What the window's QML calls.
#pragma once

#include <QtCore/QObject>
#include <QtCore/QString>
#include <QtCore/QUrl>

class Backend : public QObject {
    Q_OBJECT

public:
    // A link that would open a new window: the app has one window, so web links go to the default browser.
    Q_INVOKABLE void openInBrowser(const QUrl &url);
    // The process that draws the page ended; `status` is the view's RenderProcessTerminationStatus.
    Q_INVOKABLE void renderTerminated(int status, int exitCode);
    // The user's answer to the app's question `id` (see window.qml's askForApp).
    Q_INVOKABLE void answered(const QString &id, bool accepted);
    // Whether the page at `origin` may show notifications: a server's UI may.
    Q_INVOKABLE bool mayNotify(const QUrl &origin);
    // The folder chosen for the app (see window.qml's chooseFolder), or nothing if the chooser was closed.
    Q_INVOKABLE void folderChosen(const QUrl &folder);
};
