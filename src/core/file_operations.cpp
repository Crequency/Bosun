#include "core/file_operations.h"

#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QThreadPool>

#include <windows.h>
#include <shellapi.h>

namespace {

bool copyRecursively(const QString &source, const QString &target, QString *error)
{
    const QFileInfo info(source);
    if (info.isDir()) {
        QDir dir;
        if (!dir.mkpath(target)) {
            *error = QStringLiteral("无法创建目录 %1").arg(target);
            return false;
        }
        const QFileInfoList children = QDir(source).entryInfoList(
            QDir::AllEntries | QDir::NoDotAndDotDot | QDir::Hidden | QDir::System);
        for (const QFileInfo &child : children) {
            const QString childTarget = target + QLatin1Char('/') + child.fileName();
            if (!copyRecursively(child.absoluteFilePath(), childTarget, error)) {
                return false;
            }
        }
        return true;
    }

    if (QFile::exists(target)) {
        QFile::remove(target);
    }
    if (!QFile::copy(source, target)) {
        *error = QStringLiteral("无法复制 %1").arg(info.fileName());
        return false;
    }
    QFile::setPermissions(target, info.permissions());
    return true;
}

bool removeRecursively(const QString &path, QString *error)
{
    const QFileInfo info(path);
    if (info.isDir() && !info.isSymLink()) {
        QDir dir(path);
        if (!dir.removeRecursively()) {
            *error = QStringLiteral("无法删除目录 %1").arg(info.fileName());
            return false;
        }
        return true;
    }
    if (!QFile::remove(path)) {
        *error = QStringLiteral("无法删除 %1").arg(info.fileName());
        return false;
    }
    return true;
}

int trashFileOperation(const QStringList &paths)
{
    if (paths.isEmpty()) {
        return 0;
    }

    std::wstring buffer;
    for (const QString &path : paths) {
        const QString native = QDir::toNativeSeparators(path);
        buffer.append(native.toStdWString());
        buffer.push_back(L'\0');
    }
    buffer.push_back(L'\0');

    SHFILEOPSTRUCTW op{};
    op.wFunc = FO_DELETE;
    op.pFrom = buffer.c_str();
    op.fFlags = FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT;
    return SHFileOperationW(&op);
}

} // namespace

FileOperations::FileOperations(QObject *parent)
    : QObject(parent)
{
}

QString FileOperations::uniqueTargetPath(const QString &directory, const QString &fileName)
{
    const QDir dir(directory);
    QString candidate = dir.absoluteFilePath(fileName);
    if (!QFileInfo::exists(candidate)) {
        return candidate;
    }

    const QFileInfo info(fileName);
    const QString base = info.completeBaseName();
    const QString suffix = info.suffix();
    const QString dotSuffix = suffix.isEmpty() ? QString() : QLatin1Char('.') + suffix;

    for (int index = 2; index < 10000; ++index) {
        const QString name = QStringLiteral("%1 (%2)%3").arg(base).arg(index).arg(dotSuffix);
        candidate = dir.absoluteFilePath(name);
        if (!QFileInfo::exists(candidate)) {
            return candidate;
        }
    }
    return dir.absoluteFilePath(fileName);
}

void FileOperations::runTransfer(const QStringList &sources,
                                 const QString &targetDir,
                                 bool move,
                                 const QString &summary)
{
    if (sources.isEmpty()) {
        return;
    }

    QThreadPool::globalInstance()->start([this, sources, targetDir, move, summary]() {
        int succeeded = 0;
        QStringList errors;

        for (const QString &source : sources) {
            const QFileInfo info(source);
            if (!info.exists()) {
                continue;
            }

            QString target = uniqueTargetPath(targetDir, info.fileName());

            if (move) {
                if (QFile::rename(source, target)) {
                    ++succeeded;
                    continue;
                }
            }

            QString error;
            if (copyRecursively(source, target, &error)) {
                if (move) {
                    QString removeError;
                    removeRecursively(source, &removeError);
                }
                ++succeeded;
            } else {
                errors.append(error);
            }
        }

        const bool ok = errors.isEmpty();
        const QString text = errors.isEmpty()
                                 ? QStringLiteral("%1 %2 项").arg(summary).arg(succeeded)
                                 : QStringLiteral("%1 完成 %2 项，失败：%3")
                                       .arg(summary)
                                       .arg(succeeded)
                                       .arg(errors.join(QStringLiteral("；")));

        QMetaObject::invokeMethod(
            this,
            [this, text, ok]() {
                emit operationFinished(text, ok);
                if (!ok) {
                    emit errorOccurred(text);
                }
            },
            Qt::QueuedConnection);
    });
}

void FileOperations::copyTo(const QStringList &sources, const QString &targetDir)
{
    runTransfer(sources, targetDir, false, QStringLiteral("已复制"));
}

void FileOperations::moveTo(const QStringList &sources, const QString &targetDir)
{
    runTransfer(sources, targetDir, true, QStringLiteral("已移动"));
}

void FileOperations::trash(const QStringList &paths)
{
    if (paths.isEmpty()) {
        return;
    }

    QThreadPool::globalInstance()->start([this, paths]() {
        const int result = trashFileOperation(paths);
        const bool ok = result == 0;
        const QString text = ok ? QStringLiteral("已删除 %1 项到回收站").arg(paths.size())
                                : QStringLiteral("删除失败（代码 %1）").arg(result);
        QMetaObject::invokeMethod(
            this,
            [this, text, ok]() {
                emit operationFinished(text, ok);
                if (!ok) {
                    emit errorOccurred(text);
                }
            },
            Qt::QueuedConnection);
    });
}

void FileOperations::removePermanently(const QStringList &paths)
{
    if (paths.isEmpty()) {
        return;
    }

    QThreadPool::globalInstance()->start([this, paths]() {
        int failed = 0;
        for (const QString &path : paths) {
            QString error;
            if (!removeRecursively(path, &error)) {
                ++failed;
            }
        }
        const bool ok = failed == 0;
        const QString text = ok ? QStringLiteral("已永久删除 %1 项").arg(paths.size())
                                : QStringLiteral("有 %1 项删除失败").arg(failed);
        QMetaObject::invokeMethod(
            this,
            [this, text, ok]() {
                emit operationFinished(text, ok);
                if (!ok) {
                    emit errorOccurred(text);
                }
            },
            Qt::QueuedConnection);
    });
}

bool FileOperations::rename(const QString &path, const QString &newName)
{
    const QFileInfo info(path);
    const QString trimmed = newName.trimmed();
    if (trimmed.isEmpty() || trimmed == info.fileName()) {
        return false;
    }

    const QString target = info.absolutePath() + QLatin1Char('/') + trimmed;
    if (QFileInfo::exists(target)) {
        emit errorOccurred(QStringLiteral("目标已存在：%1").arg(trimmed));
        return false;
    }

    if (!QFile::rename(path, target)) {
        emit errorOccurred(QStringLiteral("重命名失败：%1").arg(info.fileName()));
        return false;
    }
    emit operationFinished(QStringLiteral("已重命名为 %1").arg(trimmed), true);
    return true;
}

bool FileOperations::createFolder(const QString &parentDir, const QString &name)
{
    const QString trimmed = name.trimmed();
    if (trimmed.isEmpty()) {
        return false;
    }
    QDir dir(parentDir);
    if (!dir.mkdir(trimmed)) {
        emit errorOccurred(QStringLiteral("新建文件夹失败：%1").arg(trimmed));
        return false;
    }
    emit operationFinished(QStringLiteral("已新建文件夹 %1").arg(trimmed), true);
    return true;
}

bool FileOperations::createTextFile(const QString &parentDir, const QString &name)
{
    const QString trimmed = name.trimmed();
    if (trimmed.isEmpty()) {
        return false;
    }
    QFile file(QDir(parentDir).absoluteFilePath(trimmed));
    if (!file.open(QIODevice::WriteOnly | QIODevice::NewOnly)) {
        emit errorOccurred(QStringLiteral("新建文件失败：%1").arg(trimmed));
        return false;
    }
    file.close();
    emit operationFinished(QStringLiteral("已新建文件 %1").arg(trimmed), true);
    return true;
}
