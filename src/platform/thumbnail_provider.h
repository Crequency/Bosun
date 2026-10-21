#pragma once

#include <QHash>
#include <QImage>
#include <QMutex>
#include <QQuickImageProvider>

/// 用 Windows Shell 的 IShellItemImageFactory 提取文件缩略图。
/// QML 通过 image://thumbnail/<percent-encoded-path> 访问。
class ThumbnailProvider : public QQuickImageProvider
{
public:
    explicit ThumbnailProvider(int size = 128);

    QImage requestImage(const QString &id, QSize *size, const QSize &requestedSize) override;

private:
    QImage loadFromShell(const QString &path, int pixels);
    QString cachePathForKey(const QString &path, int pixels) const;

    int m_size;
    QMutex m_mutex;
    QHash<QString, QImage> m_memoryCache;
};
