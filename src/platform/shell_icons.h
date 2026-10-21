#pragma once

#include <QHash>
#include <QImage>
#include <QMutex>
#include <QQuickImageProvider>

/// 用 Windows Shell 的类型关联图标，按「目录 / 扩展名」缓存。
/// QML 通过 image://shell-icon/<key> 访问。
class ShellIconProvider : public QQuickImageProvider
{
public:
    ShellIconProvider();

    QImage requestImage(const QString &id, QSize *size, const QSize &requestedSize) override;

private:
    QImage cached(const QString &key, int pixels);

    QHash<QString, QImage> m_cache;
    QMutex m_mutex;
};
