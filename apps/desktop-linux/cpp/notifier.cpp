#include "notifier.h"

#include <QtDBus/QDBusConnection>
#include <QtDBus/QDBusMessage>
#include <QtDBus/QDBusPendingCallWatcher>
#include <QtDBus/QDBusPendingReply>
#include <QtQml/QQmlEngine>
#include <QtWebEngineCore/QWebEngineNotification>

#include <cstdio>

namespace {

const QString kService = QStringLiteral("org.freedesktop.Notifications");
const QString kPath = QStringLiteral("/org/freedesktop/Notifications");
// The action behind a click on the notification itself.
const QString kDefaultAction = QStringLiteral("default");

QDBusConnection bus()
{
    return QDBusConnection::sessionBus();
}

QDBusMessage call(const QString &method)
{
    return QDBusMessage::createMethodCall(kService, kPath, kService, method);
}

template <typename Reply, typename Then>
void whenAnswered(const QDBusMessage &call, QObject *owner, Then &&then)
{
    auto *watcher = new QDBusPendingCallWatcher(bus().asyncCall(call), owner);
    QObject::connect(watcher, &QDBusPendingCallWatcher::finished, owner, [then = std::forward<Then>(then)](QDBusPendingCallWatcher *answered) {
        answered->deleteLater();
        then(Reply(*answered));
    });
}

} // namespace

Notifier::Notifier(const QString &appId, QObject *parent) : QObject(parent), m_appId(appId)
{
    bus().connect(kService, kPath, kService, QStringLiteral("ActionInvoked"), this, SLOT(actionInvoked(uint, QString)));
    bus().connect(kService, kPath, kService, QStringLiteral("ActivationToken"), this, SLOT(activationToken(uint, QString)));
    bus().connect(kService, kPath, kService, QStringLiteral("NotificationClosed"), this, SLOT(notificationClosed(uint, uint)));
    whenAnswered<QDBusPendingReply<QStringList>>(call(QStringLiteral("GetCapabilities")), this, [this](const QDBusPendingReply<QStringList> &reply) {
        m_markup = reply.value().contains(QStringLiteral("body-markup"));
    });
}

void Notifier::dismiss(QWebEngineNotification *notification)
{
    QQmlEngine::setObjectOwnership(notification, QQmlEngine::CppOwnership);
    m_shown.remove(notification);
    notification->disconnect(this);
    notification->close();
    notification->deleteLater();
}

void Notifier::present(QWebEngineNotification *notification)
{
    // Qt WebEngine leaves it to its QML engine's garbage collector, which never hears of it.
    QQmlEngine::setObjectOwnership(notification, QQmlEngine::CppOwnership);
    notification->setParent(this);

    // One with the same tag, from the same page, takes the earlier one's place on screen.
    Shown shown;
    for (auto it = m_shown.begin(); it != m_shown.end(); ++it) {
        QWebEngineNotification *earlier = it.key();
        if (earlier->matches(notification)) {
            shown.id = it->id;
            m_shown.erase(it);
            earlier->disconnect(this);
            earlier->deleteLater();
            break;
        }
    }
    m_shown.insert(notification, shown);
    // The page closed it.
    connect(notification, &QWebEngineNotification::closed, this, [this, notification] {
        bus().asyncCall(call(QStringLiteral("CloseNotification")) << m_shown.take(notification).id);
        notification->deleteLater();
    });

    const QString body = notification->message();
    const QVariantMap hints { { QStringLiteral("desktop-entry"), m_appId } };
    const QDBusMessage notify = call(QStringLiteral("Notify"))
        << QStringLiteral("coversync") << shown.id << m_appId << notification->title() << (m_markup ? body.toHtmlEscaped() : body)
        << QStringList { kDefaultAction, QStringLiteral("Open") } << hints << -1;
    whenAnswered<QDBusPendingReply<uint>>(notify, this, [this, notification](const QDBusPendingReply<uint> &reply) {
        const auto it = m_shown.find(notification);
        if (it == m_shown.end())
            return;
        if (reply.isError()) {
            std::fprintf(stderr, "coversync: failed to show notification: %s\n", qUtf8Printable(reply.error().message()));
            dismiss(notification);
            return;
        }
        it->id = reply.value();
    });
    notification->show();
}

// The notification the desktop calls `id`. Every app hears of every notification, so it may be none of ours.
QWebEngineNotification *Notifier::find(uint id) const
{
    for (auto it = m_shown.constBegin(); it != m_shown.constEnd(); ++it) {
        if (it->id == id)
            return it.key();
    }
    return nullptr;
}

// Comes just before the action it's for.
void Notifier::activationToken(uint id, const QString &token)
{
    if (QWebEngineNotification *notification = find(id))
        m_shown[notification].token = token;
}

// The user chose it: the window comes up, and the page hears of the click.
void Notifier::actionInvoked(uint id, const QString &action)
{
    QWebEngineNotification *notification = find(id);
    if (!notification || action != kDefaultAction)
        return;
    emit chosen(m_shown.value(notification).token.toUtf8());
    notification->click();
}

void Notifier::notificationClosed(uint id, uint)
{
    if (QWebEngineNotification *notification = find(id))
        dismiss(notification);
}
