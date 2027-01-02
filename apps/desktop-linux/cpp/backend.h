// What the window's QML calls. src/ffi.rs describes the ones that only pass something on.
#pragma once

#include <QtCore/QObject>
#include <QtCore/QString>
#include <QtCore/QUrl>

class Backend : public QObject {
    Q_OBJECT

public:
    // A link that would open a new window: the app has one window, so web links go to the default browser.
    Q_INVOKABLE void openInBrowser(const QUrl &url);
    Q_INVOKABLE void renderTerminated(int status, int exitCode);
    Q_INVOKABLE void answered(const QString &id, bool accepted);
    Q_INVOKABLE bool mayNotify(const QUrl &origin);
    Q_INVOKABLE void folderChosen(const QUrl &folder);
};
