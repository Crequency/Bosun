#include "core/clipboard_helper.h"

#include <QClipboard>
#include <QGuiApplication>
#include <QMimeData>
#include <QUrl>

#include <cstring>

#include <windows.h>

namespace {

// Windows 的 Preferred DropEffect：1 = 复制，2 = 移动
constexpr DWORD kDropEffectCopy = 1;
constexpr DWORD kDropEffectMove = 2;

QByteArray dropEffectBytes(DWORD effect)
{
    QByteArray data(sizeof(DWORD), Qt::Uninitialized);
    memcpy(data.data(), &effect, sizeof(DWORD));
    return data;
}

DWORD readDropEffect(const QMimeData *mime)
{
    const QByteArray data =
        mime->data(QStringLiteral("application/x-qt-windows-mime;value=\"Preferred DropEffect\""));
    if (data.size() != sizeof(DWORD)) {
        return kDropEffectCopy;
    }
    DWORD effect = 0;
    memcpy(&effect, data.constData(), sizeof(DWORD));
    return effect;
}

} // namespace

ClipboardHelper::ClipboardHelper(QObject *parent)
    : QObject(parent)
{
}

void ClipboardHelper::setFiles(const QStringList &paths, bool cut)
{
    QList<QUrl> urls;
    urls.reserve(paths.size());
    for (const QString &path : paths) {
        urls.append(QUrl::fromLocalFile(path));
    }

    auto *mime = new QMimeData;
    mime->setUrls(urls);
    mime->setData(QStringLiteral("application/x-qt-windows-mime;value=\"Preferred DropEffect\""),
                  dropEffectBytes(cut ? kDropEffectMove : kDropEffectCopy));

    QGuiApplication::clipboard()->setMimeData(mime);
    m_ownFiles = paths;
    m_cut = cut;
}

QStringList ClipboardHelper::files() const
{
    const QMimeData *mime = QGuiApplication::clipboard()->mimeData();
    if (!mime || !mime->hasUrls()) {
        return {};
    }

    QStringList result;
    const QList<QUrl> urls = mime->urls();
    for (const QUrl &url : urls) {
        if (url.isLocalFile()) {
            result.append(url.toLocalFile());
        }
    }
    return result;
}

bool ClipboardHelper::isCut() const
{
    const QMimeData *mime = QGuiApplication::clipboard()->mimeData();
    if (!mime) {
        return false;
    }
    return readDropEffect(mime) == kDropEffectMove;
}

void ClipboardHelper::clear()
{
    QGuiApplication::clipboard()->clear();
    m_ownFiles.clear();
    m_cut = false;
}
