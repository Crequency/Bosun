#pragma once

#include <QDateTime>
#include <QString>

namespace bosun {

QString formatSize(qint64 bytes);
QString formatDateTime(const QDateTime &value);
QString typeTextFor(const QString &extension, bool isDir);
QString parentPath(const QString &path);
bool isRootPath(const QString &path);
QString displayPath(const QString &path);
bool isImageExtension(const QString &extension);

} // namespace bosun
