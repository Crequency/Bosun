#include "core/app_paths.h"

#include <QCoreApplication>
#include <QDateTime>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QStandardPaths>

namespace bosun {
namespace {

/// --data-dir 的覆盖值；空串表示按可执行文件路径推导。
QString g_dataDirOverride;

QString homeDirectory()
{
    QString home = QDir::homePath();
    if (home.isEmpty()) {
        home = QStandardPaths::writableLocation(QStandardPaths::HomeLocation);
    }
    return QDir::cleanPath(home);
}

/// 第一次求值后固定：迁移与日志目录都建立在它之上，运行期再变会自相矛盾。
QString resolveDataDir()
{
    return AppPaths::resolveDataDirFor(QCoreApplication::applicationFilePath(), g_dataDirOverride);
}

bool copyFileWithDirs(const QString &source, const QString &target, QString *error)
{
    QDir().mkpath(QFileInfo(target).absolutePath());
    if (QFileInfo::exists(target) && !QFile::remove(target)) {
        if (error != nullptr) {
            *error = QStringLiteral("无法覆盖目标文件：%1").arg(target);
        }
        return false;
    }
    if (!QFile::copy(source, target)) {
        if (error != nullptr) {
            *error = QStringLiteral("复制失败：%1 -> %2").arg(source, target);
        }
        return false;
    }
    return true;
}

bool copyDirectoryRecursively(const QString &source, const QString &target, QString *error)
{
    const QDir sourceDir(source);
    if (!sourceDir.exists()) {
        return true;
    }
    if (!QDir().mkpath(target)) {
        if (error != nullptr) {
            *error = QStringLiteral("无法创建目录：%1").arg(target);
        }
        return false;
    }

    const QFileInfoList entries =
        sourceDir.entryInfoList(QDir::Files | QDir::Dirs | QDir::NoDotAndDotDot | QDir::Hidden);
    for (const QFileInfo &entry : entries) {
        const QString targetPath = QDir(target).filePath(entry.fileName());
        if (entry.isDir()) {
            if (!copyDirectoryRecursively(entry.absoluteFilePath(), targetPath, error)) {
                return false;
            }
            continue;
        }
        if (!copyFileWithDirs(entry.absoluteFilePath(), targetPath, error)) {
            return false;
        }
    }
    return true;
}

} // namespace

void AppPaths::setDataDirOverride(const QString &path)
{
    g_dataDirOverride = path.trimmed();
}

QString AppPaths::dataDir()
{
    static const QString directory = []() {
        const QString resolved = resolveDataDir();
        if (!resolved.isEmpty()) {
            QDir().mkpath(resolved);
        }
        return resolved;
    }();
    return directory;
}

QString AppPaths::logsDir()
{
    static const QString directory = []() {
        const QString resolved = QDir(dataDir()).filePath(QStringLiteral("logs"));
        QDir().mkpath(resolved);
        return resolved;
    }();
    return directory;
}

QString AppPaths::settingsFile()
{
    return QDir(dataDir()).filePath(QStringLiteral("settings.json"));
}

QString AppPaths::sessionFile()
{
    return QDir(dataDir()).filePath(QStringLiteral("session.json"));
}

bool AppPaths::isDevBuildPath(const QString &executablePath)
{
    if (executablePath.isEmpty()) {
        return false;
    }
    // 统一成正斜杠再判断：Windows 上路径分隔符两种都可能出现，且 --data-dir 传进来的是原生形式。
    const QString normalized = QDir::fromNativeSeparators(executablePath).toLower();
    return normalized.contains(QStringLiteral("/build/debug/"))
           || normalized.contains(QStringLiteral("/build/release/"))
           || normalized.contains(QStringLiteral("/build/agent-"));
}

bool AppPaths::isDevInstance()
{
    return isDevBuildPath(QCoreApplication::applicationFilePath());
}

QString AppPaths::resolveDataDirFor(const QString &executablePath, const QString &overridePath)
{
    const QString override = overridePath.trimmed();
    if (!override.isEmpty()) {
        return QDir::cleanPath(QDir(override).absolutePath());
    }
    const QString relative =
        isDevBuildPath(executablePath) ? QStringLiteral(".dev/bosun") : QStringLiteral(".bosun");
    return QDir::cleanPath(QDir(homeDirectory()).filePath(relative));
}

QString AppPaths::legacyDataDir()
{
    // v0.3.1 的 session 用 AppConfigLocation、日志用 AppLocalDataLocation；Windows 上两者
    // 是同一个目录（%LOCALAPPDATA%/<Org>/<App>），所以旧目录只有一个。
    const QString localAppData = qEnvironmentVariable("LOCALAPPDATA");
    if (!localAppData.isEmpty()) {
        return QDir::cleanPath(QDir(localAppData).filePath(QStringLiteral("Crequency/Bosun")));
    }
    const QString fallback = QStandardPaths::writableLocation(QStandardPaths::AppLocalDataLocation);
    return fallback.isEmpty() ? QString() : QDir::cleanPath(fallback);
}

QString AppPaths::migrationMarkerFile(const QString &targetDir)
{
    return QDir(targetDir).filePath(QStringLiteral(".migrated-from-localappdata"));
}

bool AppPaths::hasMigrationMarker(const QString &targetDir)
{
    return QFileInfo::exists(migrationMarkerFile(targetDir));
}

bool AppPaths::migrateFrom(const QString &sourceDir, const QString &targetDir, QString *error)
{
    if (sourceDir.isEmpty() || targetDir.isEmpty()) {
        if (error != nullptr) {
            *error = QStringLiteral("迁移路径为空");
        }
        return false;
    }

    const QString source = QDir::cleanPath(QDir(sourceDir).absolutePath());
    const QString target = QDir::cleanPath(QDir(targetDir).absolutePath());
    if (source.compare(target, Qt::CaseInsensitive) == 0) {
        if (error != nullptr) {
            *error = QStringLiteral("源目录与目标目录相同：%1").arg(target);
        }
        return false;
    }
    if (hasMigrationMarker(target)) {
        return false;
    }
    if (!QDir(source).exists()) {
        return false;
    }

    const QStringList files{QStringLiteral("session.json"), QStringLiteral("settings.json")};
    for (const QString &name : files) {
        const QString from = QDir(source).filePath(name);
        if (!QFileInfo::exists(from)) {
            continue;
        }
        if (!copyFileWithDirs(from, QDir(target).filePath(name), error)) {
            return false;
        }
    }

    const QString sourceLogs = QDir(source).filePath(QStringLiteral("logs"));
    if (QDir(sourceLogs).exists()
        && !copyDirectoryRecursively(sourceLogs, QDir(target).filePath(QStringLiteral("logs")),
                                     error)) {
        return false;
    }

    QDir().mkpath(target);
    QFile marker(migrationMarkerFile(target));
    if (!marker.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
        if (error != nullptr) {
            *error = QStringLiteral("无法写入迁移标记：%1").arg(marker.fileName());
        }
        return false;
    }
    marker.write(QStringLiteral("source=%1\ntime=%2\n")
                     .arg(QDir::toNativeSeparators(source),
                          QDateTime::currentDateTime().toString(Qt::ISODate))
                     .toUtf8());
    marker.close();
    return true;
}

bool AppPaths::migrateLegacyData(QString *error)
{
    return migrateFrom(legacyDataDir(), dataDir(), error);
}

} // namespace bosun
