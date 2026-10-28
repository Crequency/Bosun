#include "core/file_operations.h"

#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QThreadPool>

#include <windows.h>
#include <objbase.h>
#include <shellapi.h>

#include <string>

namespace {

/// 每个工作线程只初始化一次 COM：SHFileOperation 背后是 Shell 的 COM 组件，
/// 在没初始化的线程上调用会失败或行为未定义（QThreadPool 线程不会替我们初始化）。
struct ComInitializer
{
    ComInitializer() { CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE); }
    ~ComInitializer() { CoUninitialize(); }
};

void ensureCom()
{
    thread_local ComInitializer initializer;
    Q_UNUSED(initializer);
}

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

/// 移动失败后的兜底：复制成功后删掉源。走的是 Qt 自己的递归删除（不是"永久删除"语义），
/// 只用于 moveTo 的内部收尾。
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

/// 把一批名字压成一句话：超过 limit 个只列前面几个，剩下用"等 N 项"收口。
/// toast 只有一行，列 50 个文件名既放不下也没人看。
QString summarizeNames(const QStringList &names, const QString &separator = QStringLiteral("、"), int limit = 3)
{
    if (names.isEmpty()) {
        return QString();
    }
    if (names.size() <= limit) {
        return names.join(separator);
    }
    return names.mid(0, limit).join(separator)
           + QStringLiteral(" 等 %1 项").arg(names.size());
}

int trashFileOperation(const QStringList &paths, bool *aborted)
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
    // FOF_ALLOWUNDO：移入回收站（可撤销）；FOF_NOCONFIRMATION：不要系统确认框——
    // Explorer 的 Delete 也不确认，退路是回收站；FOF_NOERRORUI/FOF_SILENT：失败不要
    // Shell 弹窗，留给调用方汇总。
    op.fFlags = FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT;
    const int result = SHFileOperationW(&op);
    *aborted = op.fAnyOperationsAborted != FALSE;
    return result;
}

/// Win32 API 的长路径形式。
///
/// MAX_PATH 限制只对"不带 \\?\ 前缀"的路径生效，而文件管理器迟早会遇到 >260 字符的路径。
/// 统一加前缀比在每个调用点判断长度可靠：加错了顶多是 API 报"路径无效"，不加则一定截断。
std::wstring extendedPath(const QString &path)
{
    QString absolute = QDir::cleanPath(QDir(path).absolutePath());
    absolute.replace(QLatin1Char('/'), QLatin1Char('\\'));
    if (absolute.startsWith(QStringLiteral("\\\\?\\"))) {
        return absolute.toStdWString();
    }
    if (absolute.startsWith(QStringLiteral("\\\\"))) {
        // UNC 路径要写成 \\?\UNC\server\share，而不是 \\?\\\server\share。
        return (QStringLiteral("\\\\?\\UNC\\") + absolute.mid(2)).toStdWString();
    }
    return (QStringLiteral("\\\\?\\") + absolute).toStdWString();
}

/// 把 Win32 错误码翻成用户能据此行动的中文；认不出来的再退回系统原文。
QString win32ErrorText(DWORD code)
{
    switch (code) {
    case ERROR_ACCESS_DENIED:
        return QStringLiteral("拒绝访问（可能被占用或受系统保护）");
    case ERROR_SHARING_VIOLATION:
    case ERROR_LOCK_VIOLATION:
        return QStringLiteral("文件正在被其他程序使用");
    case ERROR_FILE_NOT_FOUND:
    case ERROR_PATH_NOT_FOUND:
        return QStringLiteral("路径已不存在");
    case ERROR_DIR_NOT_EMPTY:
        return QStringLiteral("目录里还有删不掉的项");
    default:
        break;
    }

    wchar_t *buffer = nullptr;
    const DWORD length = FormatMessageW(FORMAT_MESSAGE_ALLOCATE_BUFFER | FORMAT_MESSAGE_FROM_SYSTEM
                                            | FORMAT_MESSAGE_IGNORE_INSERTS,
                                        nullptr, code, 0, reinterpret_cast<wchar_t *>(&buffer), 0,
                                        nullptr);
    QString text;
    if (length > 0 && buffer != nullptr) {
        text = QString::fromWCharArray(buffer, static_cast<int>(length)).trimmed();
    }
    if (buffer != nullptr) {
        LocalFree(buffer);
    }
    return text.isEmpty() ? QStringLiteral("系统错误 %1").arg(code) : text;
}

/// 递归删除单个条目；失败时 error 里是这一条的原因。
///
/// 语义刻意收得很窄：只删"这个路径本身"，遇到重解析点（符号链接 / junction）不跟进去——
/// 否则删一个指向 C:\ 的 junction 就成了删 C 盘。目录联接用 RemoveDirectoryW 删链接本身。
bool deleteTree(const QString &path, QString *error)
{
    const std::wstring wide = extendedPath(path);
    const DWORD attributes = GetFileAttributesW(wide.c_str());
    if (attributes == INVALID_FILE_ATTRIBUTES) {
        const DWORD code = GetLastError();
        // 已经不存在算成功：一次批量删除里，前一项的删除可能顺带带走了这一项。
        if (code == ERROR_FILE_NOT_FOUND || code == ERROR_PATH_NOT_FOUND) {
            return true;
        }
        *error = win32ErrorText(code);
        return false;
    }

    const bool isDirectory = (attributes & FILE_ATTRIBUTE_DIRECTORY) != 0;
    const bool isReparsePoint = (attributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0;

    if (isDirectory && !isReparsePoint) {
        WIN32_FIND_DATAW entry{};
        const std::wstring pattern = wide + L"\\*";
        const HANDLE find = FindFirstFileW(pattern.c_str(), &entry);
        if (find != INVALID_HANDLE_VALUE) {
            do {
                const QString name = QString::fromWCharArray(entry.cFileName);
                if (name == QLatin1String(".") || name == QLatin1String("..")) {
                    continue;
                }
                QString childError;
                if (!deleteTree(path + QLatin1Char('\\') + name, &childError)) {
                    FindClose(find);
                    *error = childError;
                    return false;
                }
            } while (FindNextFileW(find, &entry));
            FindClose(find);
        }
    }

    if ((attributes & (FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_SYSTEM)) != 0) {
        // 用户已经在对话框里确认过"永久删除"：替他摘掉只读/系统属性再删。
        // Explorer 遇到只读会再问一次，我们只问一次就够。
        SetFileAttributesW(wide.c_str(), attributes & ~(FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_SYSTEM));
    }

    const BOOL removed = isDirectory ? RemoveDirectoryW(wide.c_str()) : DeleteFileW(wide.c_str());
    if (!removed) {
        *error = win32ErrorText(GetLastError());
        return false;
    }
    return true;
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
        ensureCom();
        bool aborted = false;
        const int result = trashFileOperation(paths, &aborted);

        // SHFileOperation 只回一个批级返回码，逐项结果只能靠"还在不在"反推：
        // 这样汇总里能写出具体哪几项没删掉，而不是一句没有信息量的"删除失败"。
        QStringList remaining;
        for (const QString &path : paths) {
            const QFileInfo info(path);
            if (info.exists() || info.isSymLink()) {
                remaining.append(info.fileName());
            }
        }

        const int removed = paths.size() - remaining.size();
        const bool ok = result == 0 && remaining.isEmpty() && !aborted;

        QString text;
        if (ok) {
            text = QStringLiteral("已删除 %1 项到回收站").arg(removed);
        } else if (aborted) {
            text = QStringLiteral("已取消：%1 项中已有 %2 项移入回收站").arg(paths.size()).arg(removed);
        } else {
            text = QStringLiteral("已移到回收站 %1 项，%2 项失败（可能正被占用或权限不足）：%3")
                       .arg(removed)
                       .arg(remaining.size())
                       .arg(summarizeNames(remaining));
        }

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
        int removed = 0;
        QStringList failures;
        for (const QString &path : paths) {
            // 确认框打开到点确认之间，文件可能已经被别的程序删了/移走：这类项既不算
            // "已删除"也不算失败，直接跳过，免得汇总里给出一个虚高的数字。
            const QFileInfo info(path);
            if (!info.exists() && !info.isSymLink()) {
                continue;
            }
            QString error;
            if (deleteTree(path, &error)) {
                ++removed;
                continue;
            }
            failures.append(QStringLiteral("%1（%2）").arg(QFileInfo(path).fileName(), error));
        }

        const bool ok = failures.isEmpty();
        QString text;
        if (ok) {
            text = QStringLiteral("已永久删除 %1 项").arg(removed);
        } else {
            // 失败项自带原因，逗号换成分号更易读；超过 3 条同样用"等 N 项"收口。
            text = QStringLiteral("已永久删除 %1 项，%2 项失败：%3")
                       .arg(removed)
                       .arg(failures.size())
                       .arg(summarizeNames(failures, QStringLiteral("；")));
        }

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
