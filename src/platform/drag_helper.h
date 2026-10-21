#pragma once

#include <QObject>
#include <QQuickItem>
#include <QStringList>
#include <QUrl>
#include <QtQml/qqmlregistration.h>

/// 把文件列表拖出到资源管理器等外部程序（原生 OLE 拖放），
/// 以及把 DropArea 收到的 URL 转成本地路径。
class DragHelper : public QObject
{
    Q_OBJECT
    QML_ELEMENT

public:
    explicit DragHelper(QObject *parent = nullptr);

    Q_INVOKABLE void startFileDrag(QQuickItem *source, const QStringList &paths, bool move);
    Q_INVOKABLE QString toLocalPath(const QUrl &url) const;
    Q_INVOKABLE QStringList toLocalPaths(const QList<QUrl> &urls) const;
};
