#pragma once

#include <QHash>
#include <QImage>
#include <QMutex>
#include <QQuickImageProvider>
#include <QString>

/// 用 Windows Shell 的 IShellItemImageFactory 提取文件缩略图。
/// QML 通过 image://thumbnail/<percent-encoded-path> 访问。
///
/// 磁盘缓存目录由调用方注入（main.cpp 传 <dataDir>/thumbnails），平台层自己不推导路径：
/// AppPaths 在 core/ 里，platform 反向依赖 core 会把层次打穿；而把"~/.bosun、开发实例、
/// --data-dir"那套判定复制一份到 platform 又等于把规则维护两份。注入只有一个参数，
/// 而 main.cpp 本来就是唯一知道数据目录的地方。缓存目录为空时退化成"只用内存缓存"。
class ThumbnailProvider : public QQuickImageProvider
{
public:
    explicit ThumbnailProvider(int size = 128, const QString &cacheDirectory = QString());

    QImage requestImage(const QString &id, QSize *size, const QSize &requestedSize) override;

private:
    QImage loadFromShell(const QString &path, int pixels);
    QString cachePathForKey(const QString &path, int pixels) const;

    int m_size;
    QString m_cacheDirectory;
    QMutex m_mutex;
    QHash<QString, QImage> m_memoryCache;
};
