#include "platform/shell_icon_path_provider.h"

#include "platform/shell_icons.h"

#include <QFileInfo>
#include <QUrl>

namespace {

/// 缓存上限按"最多留住多少个图标"算：256px 图标解码后约 256 KB，128 个约 32 MB，
/// 够覆盖一次滚动里看过的行，又不至于让进程常驻几百 MB。
constexpr int kMaxCachedIcons = 128;

} // namespace

ShellIconPathProvider::ShellIconPathProvider(int defaultPixels)
    : QQuickImageProvider(QQuickImageProvider::Image)
    , m_defaultPixels(qBound(16, defaultPixels, 256))
{
    // 角标要用 Fluent 字形绘制，字体必须在主线程装进 Qt：provider 构造发生在 main() 里，
    // 而 requestImage 跑在 QQuickPixmapReader 线程上，那条线程只该查表、不该改全局字体库。
    bosun::platform::prewarmIconFont();
}

QImage ShellIconPathProvider::requestImage(const QString &id, QSize *size, const QSize &requestedSize)
{
    int pixels = m_defaultPixels;
    if (requestedSize.isValid() && requestedSize.width() > 0) {
        pixels = qBound(16, requestedSize.width(), 256);
    }

    QString path;
    bool badge = false;
    const QString key = parseId(id, &path, &badge) + QLatin1Char('#') + QString::number(pixels);
    if (path.isEmpty() || !QFileInfo::exists(path)) {
        return {};
    }

    {
        QMutexLocker locker(&m_mutex);
        const auto it = m_cache.constFind(key);
        if (it != m_cache.constEnd()) {
            m_order.removeOne(key);
            m_order.append(key);
            const QImage cached = it.value();
            if (size != nullptr && !cached.isNull()) {
                *size = cached.size();
            }
            return cached;
        }
    }

    const QImage icon = bosun::platform::shellIconForPath(path, pixels, badge);

    QMutexLocker locker(&m_mutex);
    if (!m_cache.contains(key)) {
        m_cache.insert(key, icon);
        m_order.append(key);
        while (m_order.size() > kMaxCachedIcons) {
            m_cache.remove(m_order.takeFirst());
        }
    }
    if (size != nullptr && !icon.isNull()) {
        *size = icon.size();
    }
    return icon;
}

QString ShellIconPathProvider::parseId(const QString &id, QString *path, bool *badge)
{
    QString encoded = id;
    *badge = false;

    const int query = encoded.indexOf(QLatin1Char('?'));
    if (query >= 0) {
        *badge = encoded.mid(query + 1).contains(QLatin1String("badge=1"));
        encoded.truncate(query);
    }

    *path = QUrl::fromPercentEncoding(encoded.toUtf8());

    // 键里带 mtime 与大小：图标资源被替换后必须重新问 Shell，否则一直显示旧图标。
    const QFileInfo info(*path);
    return QStringLiteral("%1#%2#%3#%4")
        .arg(*path)
        .arg(info.lastModified().toMSecsSinceEpoch())
        .arg(info.size())
        .arg(*badge ? 1 : 0);
}
