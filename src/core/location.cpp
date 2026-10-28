#include "core/location.h"

#include "core/file_utils.h"

#include <QDir>

namespace bosun {
namespace {

/// 目录的显示名：驱动器根给 "C:\\"（与 v0.3.0 的页签标题一致），其它给最后一段目录名。
QString displayNameForPath(const QString &cleanPath)
{
    if (isRootPath(cleanPath)) {
        return QDir::toNativeSeparators(cleanPath);
    }
    const QString name = QDir(cleanPath).dirName();
    return name.isEmpty() ? QDir::toNativeSeparators(cleanPath) : name;
}

} // namespace

QString locationSchemeName(LocationScheme scheme)
{
    switch (scheme) {
    case LocationScheme::Fs:
        return QStringLiteral("fs");
    case LocationScheme::ThisPc:
        return QStringLiteral("thispc");
    case LocationScheme::Recycle:
        return QStringLiteral("recycle");
    case LocationScheme::Search:
        return QStringLiteral("search");
    }
    return QStringLiteral("fs");
}

bool locationSchemeFromName(const QString &name, LocationScheme *scheme)
{
    const QString lower = name.trimmed().toLower();
    LocationScheme parsed = LocationScheme::Fs;
    if (lower == QLatin1String("fs")) {
        parsed = LocationScheme::Fs;
    } else if (lower == QLatin1String("thispc")) {
        parsed = LocationScheme::ThisPc;
    } else if (lower == QLatin1String("recycle")) {
        parsed = LocationScheme::Recycle;
    } else if (lower == QLatin1String("search")) {
        parsed = LocationScheme::Search;
    } else {
        return false;
    }
    if (scheme != nullptr) {
        *scheme = parsed;
    }
    return true;
}

Location Location::fs(const QString &path)
{
    Location location;
    location.scheme = LocationScheme::Fs;

    QString cleaned = path.trimmed();
    // "fs:///C:/Windows" 这类 URI 写法带前导斜杠；只在「去掉斜杠后是盘符路径」时才剥，
    // 否则会把 UNC 的 "//server/share" 砸掉。
    if (cleaned.startsWith(QLatin1Char('/'))) {
        QString withoutLeading = cleaned;
        while (withoutLeading.startsWith(QLatin1Char('/')) && withoutLeading.size() > 1) {
            withoutLeading.remove(0, 1);
        }
        if (withoutLeading.size() >= 2 && withoutLeading.at(1) == QLatin1Char(':')) {
            cleaned = withoutLeading;
        }
    }

    if (!cleaned.isEmpty()) {
        // cleanPath 统一分隔符并消掉 "." / ".."，返回值是正斜杠形式（与 v0.3.0 的模型一致）。
        location.path = QDir::cleanPath(cleaned);
        location.displayName = displayNameForPath(location.path);
    }
    return location;
}

Location Location::thisPc()
{
    Location location;
    location.scheme = LocationScheme::ThisPc;
    location.displayName = QStringLiteral("此电脑");
    return location;
}

Location Location::recycle()
{
    Location location;
    location.scheme = LocationScheme::Recycle;
    location.displayName = QStringLiteral("回收站");
    return location;
}

Location Location::search(const QString &query)
{
    Location location;
    location.scheme = LocationScheme::Search;
    location.path = query.trimmed();
    location.displayName = location.path.isEmpty() ? QStringLiteral("搜索") : location.path;
    return location;
}

QString Location::toUri() const
{
    QString uri = locationSchemeName(scheme) + QLatin1Char(':');
    if (scheme == LocationScheme::Fs || scheme == LocationScheme::Search) {
        uri += path;
    }
    return uri;
}

Location Location::fromUri(const QString &uri)
{
    const QString trimmed = uri.trimmed();
    const int colon = trimmed.indexOf(QLatin1Char(':'));
    if (colon > 0) {
        LocationScheme scheme = LocationScheme::Fs;
        if (locationSchemeFromName(trimmed.left(colon), &scheme)) {
            const QString payload = trimmed.mid(colon + 1);
            switch (scheme) {
            case LocationScheme::Fs:
                return Location::fs(payload);
            case LocationScheme::ThisPc:
                return Location::thisPc();
            case LocationScheme::Recycle:
                return Location::recycle();
            case LocationScheme::Search:
                return Location::search(payload);
            }
        }
    }
    // 没有认识的 scheme：地址栏里直接敲进来的路径。
    return Location::fs(trimmed);
}

bool Location::isValid() const
{
    switch (scheme) {
    case LocationScheme::Fs:
        return !path.isEmpty();
    case LocationScheme::Search:
        return !path.isEmpty();
    case LocationScheme::ThisPc:
    case LocationScheme::Recycle:
        return true;
    }
    return false;
}

bool Location::operator==(const Location &other) const
{
    if (scheme != other.scheme) {
        return false;
    }
    if (scheme == LocationScheme::Fs) {
        return path.compare(other.path, Qt::CaseInsensitive) == 0;
    }
    if (scheme == LocationScheme::Search) {
        return path == other.path;
    }
    return true;
}

} // namespace bosun
