#include "platform/win_fs.h"

#include <QDir>
#include <QFile>
#include <QStringList>

#include <windows.h>

namespace bosun::platform {
namespace {

QDateTime fileTimeToDateTime(const FILETIME &fileTime)
{
    ULARGE_INTEGER value;
    value.LowPart = fileTime.dwLowDateTime;
    value.HighPart = fileTime.dwHighDateTime;
    if (value.QuadPart == 0) {
        return QDateTime();
    }

    // FILETIME 从 1601-01-01 起，以 100ns 为单位。
    constexpr qint64 epochDelta = 116444736000000000LL;
    const qint64 msecsSinceEpoch = (static_cast<qint64>(value.QuadPart) - epochDelta) / 10000;
    return QDateTime::fromMSecsSinceEpoch(msecsSinceEpoch);
}

QString extensionOf(const QString &name)
{
    const int dot = name.lastIndexOf(QLatin1Char('.'));
    if (dot <= 0 || dot == name.size() - 1) {
        return QString();
    }
    return name.mid(dot + 1).toLower();
}

} // namespace

bool enumerateDirectory(const QString &path,
                        const std::function<void(FileEntry &&)> &onEntry,
                        const std::atomic_bool *cancel,
                        QString *errorMessage)
{
    if (path.isEmpty()) {
        if (errorMessage) {
            *errorMessage = QStringLiteral("路径为空");
        }
        return false;
    }

    QString pattern = QDir::toNativeSeparators(path);
    if (!pattern.endsWith(QLatin1Char('\\'))) {
        pattern += QLatin1Char('\\');
    }
    pattern += QLatin1Char('*');

    WIN32_FIND_DATAW data{};
    // FindExInfoBasic 跳过 8.3 文件名；LARGE_FETCH 让内核一次返回更多条目。
    HANDLE handle = FindFirstFileExW(reinterpret_cast<LPCWSTR>(pattern.utf16()),
                                     FindExInfoBasic,
                                     &data,
                                     FindExSearchNameMatch,
                                     nullptr,
                                     FIND_FIRST_EX_LARGE_FETCH);
    if (handle == INVALID_HANDLE_VALUE) {
        const DWORD error = GetLastError();
        if (errorMessage) {
            if (error == ERROR_FILE_NOT_FOUND) {
                *errorMessage = QStringLiteral("目录为空或不存在");
            } else if (error == ERROR_ACCESS_DENIED) {
                *errorMessage = QStringLiteral("拒绝访问");
            } else {
                *errorMessage = QStringLiteral("枚举失败，错误码 %1").arg(error);
            }
        }
        return error == ERROR_FILE_NOT_FOUND;
    }

    const QString basePath = QDir::toNativeSeparators(path);
    const QString prefix = basePath.endsWith(QLatin1Char('\\')) ? basePath : basePath + QLatin1Char('\\');

    do {
        if (cancel && cancel->load(std::memory_order_relaxed)) {
            FindClose(handle);
            return false;
        }

        const QString name = QString::fromWCharArray(data.cFileName);
        if (name == QLatin1String(".") || name == QLatin1String("..")) {
            continue;
        }

        FileEntry entry;
        entry.name = name;
        entry.path = prefix + name;
        entry.attributes = data.dwFileAttributes;
        entry.isDir = (data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0;
        entry.isHidden = (data.dwFileAttributes & FILE_ATTRIBUTE_HIDDEN) != 0;
        entry.isSymlink = (data.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0;
        entry.isDrive = false;
        entry.extension = entry.isDir ? QString() : extensionOf(name);
        entry.size = entry.isDir
                         ? 0
                         : (static_cast<qint64>(data.nFileSizeHigh) << 32) | static_cast<qint64>(data.nFileSizeLow);
        entry.modified = fileTimeToDateTime(data.ftLastWriteTime);
        entry.created = fileTimeToDateTime(data.ftCreationTime);

        onEntry(std::move(entry));
    } while (FindNextFileW(handle, &data) != 0);

    FindClose(handle);
    return true;
}

QStringList listDrives()
{
    QStringList drives;
    const DWORD mask = GetLogicalDrives();
    for (int i = 0; i < 26; ++i) {
        if ((mask & (1u << i)) == 0) {
            continue;
        }
        const wchar_t letter = static_cast<wchar_t>(L'A' + i);
        wchar_t root[4] = {letter, L':', L'\\', L'\0'};
        const UINT type = GetDriveTypeW(root);
        if (type == DRIVE_UNKNOWN || type == DRIVE_NO_ROOT_DIR) {
            continue;
        }
        drives.append(QString::fromWCharArray(root));
    }
    return drives;
}

} // namespace bosun::platform
