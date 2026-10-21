#include "platform/system_places.h"

#include <QDir>
#include <QStandardPaths>

#include <windows.h>

namespace {

QVariantMap makeEntry(const QString &name, const QString &path, const QString &icon)
{
    QVariantMap entry;
    entry.insert(QStringLiteral("name"), name);
    entry.insert(QStringLiteral("path"), QDir::toNativeSeparators(path));
    entry.insert(QStringLiteral("icon"), icon);
    return entry;
}

} // namespace

SystemPlaces::SystemPlaces(QObject *parent)
    : QObject(parent)
{
}

QVariantList SystemPlaces::places() const
{
    QVariantList result;

    struct Entry
    {
        const char *label;
        QStandardPaths::StandardLocation location;
    };

    const Entry entries[] = {
        {"桌面", QStandardPaths::DesktopLocation},
        {"文档", QStandardPaths::DocumentsLocation},
        {"下载", QStandardPaths::DownloadLocation},
        {"图片", QStandardPaths::PicturesLocation},
        {"音乐", QStandardPaths::MusicLocation},
        {"视频", QStandardPaths::MoviesLocation},
    };

    for (const Entry &entry : entries) {
        const QString path = QStandardPaths::writableLocation(entry.location);
        if (path.isEmpty() || !QDir(path).exists()) {
            continue;
        }
        result.append(makeEntry(QString::fromUtf8(entry.label), path, QStringLiteral("folder")));
    }

    const QString home = QDir::homePath();
    if (!home.isEmpty()) {
        result.prepend(makeEntry(QStringLiteral("主目录"), home, QStringLiteral("folder")));
    }

    return result;
}

QVariantList SystemPlaces::drives() const
{
    QVariantList result;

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

        wchar_t volumeName[MAX_PATH] = {};
        QString label;
        if (GetVolumeInformationW(root, volumeName, MAX_PATH, nullptr, nullptr, nullptr, nullptr, 0)) {
            label = QString::fromWCharArray(volumeName).trimmed();
        }
        if (label.isEmpty()) {
            switch (type) {
            case DRIVE_REMOVABLE:
                label = QStringLiteral("可移动磁盘");
                break;
            case DRIVE_CDROM:
                label = QStringLiteral("光驱");
                break;
            case DRIVE_REMOTE:
                label = QStringLiteral("网络驱动器");
                break;
            default:
                label = QStringLiteral("本地磁盘");
                break;
            }
        }

        const QString path = QString::fromWCharArray(root);
        const QString display = QStringLiteral("%1 (%2)").arg(label, QString::fromWCharArray(root, 2));
        // 用 drive-<盘符> 让图标提供者查询该盘的真实类型图标
        const QString iconKey = QStringLiteral("drive-") + QString::fromWCharArray(root, 1);
        result.append(makeEntry(display, path, iconKey));
    }

    return result;
}
