// Shows a page's notifications (the web's Notification, which Qt WebEngine hands to the app) as the desktop's,
// through its notification service (org.freedesktop.Notifications).
#pragma once

#include <QtCore/QHash>
#include <QtCore/QObject>
#include <QtCore/QString>

class QWebEngineNotification;

class Notifier : public QObject {
    Q_OBJECT

public:
    // `appId` is the app's desktop entry, and the name of its icon.
    explicit Notifier(const QString &appId, QObject *parent = nullptr);

    // Shows `notification`, which is the notifier's from here on, in place of an earlier one it replaces.
    void present(QWebEngineNotification *notification);
    // Lets go of `notification`, and tells the page that it's closed.
    void dismiss(QWebEngineNotification *notification);

signals:
    // A notification was chosen: the window comes up, with the desktop's token for that (or none).
    void chosen(const QByteArray &activationToken);

private slots:
    void actionInvoked(uint id, const QString &action);
    void activationToken(uint id, const QString &token);
    void notificationClosed(uint id, uint reason);

private:
    // What the desktop said of a notification on screen.
    struct Shown {
        uint id = 0; // its number for it, once it has answered
        QString token; // its token for bringing the window up, once it's chosen
    };

    QWebEngineNotification *find(uint id) const;

    QString m_appId;
    bool m_markup = false; // the desktop reads a body as markup
    QHash<QWebEngineNotification *, Shown> m_shown;
};
