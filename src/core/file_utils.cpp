#include "core/file_utils.h"

#include <QDir>
#include <QFileInfo>
#include <QLocale>
#include <QRegularExpression>

namespace bosun {

QString formatSize(qint64 bytes)
{
    if (bytes < 1024) {
        return QLocale().toString(bytes) + QStringLiteral(" B");
    }

    static const char *const units[] = {"KB", "MB", "GB", "TB", "PB"};
    double value = static_cast<double>(bytes) / 1024.0;
    int unit = 0;
    while (value >= 1024.0 && unit < 4) {
        value /= 1024.0;
        ++unit;
    }

    const int decimals = value < 10.0 ? 2 : (value < 100.0 ? 1 : 0);
    return QLocale().toString(value, 'f', decimals) + QLatin1Char(' ') + QLatin1String(units[unit]);
}

QString formatDateTime(const QDateTime &value)
{
    if (!value.isValid()) {
        return QStringLiteral("—");
    }
    return value.toString(QStringLiteral("yyyy-MM-dd HH:mm"));
}

QString typeTextFor(const QString &extension, bool isDir)
{
    if (isDir) {
        return QStringLiteral("文件夹");
    }
    if (extension.isEmpty()) {
        return QStringLiteral("文件");
    }
    return extension.toUpper() + QStringLiteral(" 文件");
}

QString parentPath(const QString &path)
{
    if (path.isEmpty()) {
        return QString();
    }
    QDir dir(path);
    if (!dir.cdUp()) {
        return path;
    }
    return QDir::cleanPath(dir.absolutePath());
}

bool isRootPath(const QString &path)
{
    const QString clean = QDir::cleanPath(path);
    static const QRegularExpression driveRoot(QStringLiteral("^[A-Za-z]:[/\\\\]?$"));
    return driveRoot.match(clean).hasMatch();
}

bool isImageExtension(const QString &extension)
{
    static const QStringList list = {
        QStringLiteral("png"), QStringLiteral("jpg"), QStringLiteral("jpeg"), QStringLiteral("gif"),
        QStringLiteral("bmp"), QStringLiteral("webp"), QStringLiteral("ico"), QStringLiteral("tif"),
        QStringLiteral("tiff"), QStringLiteral("heic"), QStringLiteral("avif"),
    };
    return list.contains(extension.toLower());
}

QString displayPath(const QString &path)
{
    QString result = QDir::toNativeSeparators(path);
    if (result.size() > 1 && result.endsWith(QLatin1Char('\\'))) {
        result.chop(1);
    }
    return result;
}

} // namespace bosun
