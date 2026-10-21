#include "platform/drag_helper.h"

#include <QDrag>
#include <QMimeData>
#include <QQuickItem>
#include <QUrl>

#include <cstring>

#include <windows.h>

namespace {

QByteArray dropEffectBytes(DWORD effect)
{
    QByteArray data(sizeof(DWORD), Qt::Uninitialized);
    memcpy(data.data(), &effect, sizeof(DWORD));
    return data;
}

} // namespace

DragHelper::DragHelper(QObject *parent)
    : QObject(parent)
{
}

void DragHelper::startFileDrag(QQuickItem *source, const QStringList &paths, bool move)
{
    if (!source || paths.isEmpty()) {
        return;
    }

    auto *mime = new QMimeData;

    QList<QUrl> urls;
    urls.reserve(paths.size());
    for (const QString &path : paths) {
        urls.append(QUrl::fromLocalFile(path));
    }
    mime->setUrls(urls);

    // 告知目标程序这是「移动」还是「复制」意图（资源管理器据此决定行为）。
    constexpr DWORD kDropEffectCopy = 1;
    constexpr DWORD kDropEffectMove = 2;
    mime->setData(QStringLiteral("application/x-qt-windows-mime;value=\"Preferred DropEffect\""),
                  dropEffectBytes(move ? kDropEffectMove : kDropEffectCopy));

    QDrag drag(source);
    drag.setMimeData(mime);
    drag.exec(move ? Qt::MoveAction : Qt::CopyAction, Qt::CopyAction);
}

QString DragHelper::toLocalPath(const QUrl &url) const
{
    return url.isLocalFile() ? url.toLocalFile() : QString();
}

QStringList DragHelper::toLocalPaths(const QList<QUrl> &urls) const
{
    QStringList result;
    result.reserve(urls.size());
    for (const QUrl &url : urls) {
        if (url.isLocalFile()) {
            result.append(url.toLocalFile());
        }
    }
    return result;
}
