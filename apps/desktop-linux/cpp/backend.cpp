#include "backend.h"

#include "coversync-desktop-linux/src/ffi.cxx.h"

#include <QtGui/QDesktopServices>

#include <cstdio>

void Backend::openInBrowser(const QUrl &url)
{
    // Only web links: a page mustn't be able to have the system open a file or another app.
    if (url.scheme() != QLatin1String("http") && url.scheme() != QLatin1String("https"))
        return;
    if (!QDesktopServices::openUrl(url))
        std::fprintf(stderr, "coversync: couldn't open %s in the browser\n", url.toEncoded().constData());
}

void Backend::renderTerminated(int status, int exitCode)
{
    render_terminated(status, exitCode);
}

void Backend::answered(const QString &id, bool accepted)
{
    ::answered(id.toULongLong(), accepted);
}

bool Backend::mayNotify(const QUrl &origin)
{
    const QByteArray asked = origin.toString(QUrl::FullyEncoded).toUtf8();
    return may_notify(rust::Str(asked.constData(), static_cast<std::size_t>(asked.size())));
}

void Backend::folderChosen(const QUrl &folder)
{
    const QByteArray path = folder.toLocalFile().toUtf8();
    folder_chosen(rust::Str(path.constData(), static_cast<std::size_t>(path.size())));
}
