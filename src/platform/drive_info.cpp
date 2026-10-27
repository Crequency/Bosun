#include "platform/drive_info.h"

#include <QStringList>

#include <cmath>

#include <windows.h>

namespace {

/// 卷标读不到时按驱动器类型给个能认出来的名字。
QString fallbackLabel(UINT type)
{
    switch (type) {
    case DRIVE_REMOVABLE:
        return QStringLiteral("可移动磁盘");
    case DRIVE_CDROM:
        return QStringLiteral("光驱");
    case DRIVE_REMOTE:
        return QStringLiteral("网络驱动器");
    case DRIVE_RAMDISK:
        return QStringLiteral("内存盘");
    default:
        return QStringLiteral("本地磁盘");
    }
}

QString volumeLabel(const wchar_t *root)
{
    wchar_t buffer[MAX_PATH] = {};
    if (!GetVolumeInformationW(root, buffer, MAX_PATH, nullptr, nullptr, nullptr, nullptr, 0)) {
        return {};
    }
    return QString::fromWCharArray(buffer).trimmed();
}

} // namespace

namespace bosun::platform {

UsageLevel usageLevel(double ratio)
{
    if (ratio >= 0.95) {
        return UsageLevel::Critical;
    }
    if (ratio >= 0.85) {
        return UsageLevel::High;
    }
    return UsageLevel::Normal;
}

QVector<DriveInfo> queryDrives()
{
    QVector<DriveInfo> result;

    const DWORD mask = GetLogicalDrives();
    for (int i = 0; i < 26; ++i) {
        if ((mask & (1u << i)) == 0) {
            continue;
        }

        wchar_t root[4] = {static_cast<wchar_t>(L'A' + i), L':', L'\\', L'\0'};
        const UINT type = GetDriveTypeW(root);
        if (type == DRIVE_UNKNOWN || type == DRIVE_NO_ROOT_DIR) {
            continue;
        }

        DriveInfo drive;
        drive.rootPath = QString::fromWCharArray(root);
        drive.letter = drive.rootPath.left(2);
        drive.label = volumeLabel(root);
        if (drive.label.isEmpty()) {
            drive.label = fallbackLabel(type);
        }
        drive.displayName = QStringLiteral("%1 (%2)").arg(drive.label, drive.letter);
        // 用 drive-<盘符> 让图标提供者去查这个盘的真实类型图标。
        drive.iconKey = QStringLiteral("drive-") + drive.letter.left(1);

        ULARGE_INTEGER available{};
        ULARGE_INTEGER total{};
        ULARGE_INTEGER freeTotal{};
        if (GetDiskFreeSpaceExW(root, &available, &total, &freeTotal)) {
            drive.totalBytes = total.QuadPart;
            drive.availableBytes = available.QuadPart;
            drive.usedBytes = drive.totalBytes > drive.availableBytes
                                  ? drive.totalBytes - drive.availableBytes
                                  : 0;
            drive.capacityKnown = true;
        }

        result.append(drive);
    }

    return result;
}

double usedRatio(const DriveInfo &drive)
{
    if (!drive.capacityKnown || drive.totalBytes == 0) {
        return -1.0;
    }
    return static_cast<double>(drive.usedBytes) / static_cast<double>(drive.totalBytes);
}

QString formatBytes(quint64 bytes)
{
    static const QStringList units = {
        QStringLiteral("B"),
        QStringLiteral("KB"),
        QStringLiteral("MB"),
        QStringLiteral("GB"),
        QStringLiteral("TB"),
        QStringLiteral("PB"),
    };

    double value = static_cast<double>(bytes);
    int unit = 0;
    while (value >= 1024.0 && unit + 1 < units.size()) {
        value /= 1024.0;
        ++unit;
    }

    int decimals = 0;
    if (unit > 0) {
        decimals = value < 10.0 ? 2 : (value < 100.0 ? 1 : 0);
    }

    // 截断到显示精度。不加 epsilon：字节数在 double 里是精确的，除以 1024 的幂也精确，
    // 剩下的 .9999 都是"真的差一点点"（例如 1 TiB - 1 字节），这类值本来就该显示
    // 1023 GB 而不是被吸附成 1024 GB。
    const double scale = std::pow(10.0, decimals);
    value = std::floor(value * scale) / scale;

    return QStringLiteral("%1 %2").arg(QString::number(value, 'f', decimals), units.at(unit));
}

QColor systemAccentColor()
{
    // AccentColor 是 ABGR 打包的 COLORREF：低字节是 R，正好对上 GetRValue 系列宏。
    DWORD packed = 0;
    HKEY key = nullptr;
    if (RegOpenKeyExW(HKEY_CURRENT_USER, L"Software\\Microsoft\\Windows\\DWM", 0,
                      KEY_QUERY_VALUE, &key) == ERROR_SUCCESS) {
        DWORD size = sizeof(packed);
        DWORD type = 0;
        RegQueryValueExW(key, L"AccentColor", nullptr, &type,
                         reinterpret_cast<LPBYTE>(&packed), &size);
        RegCloseKey(key);
    }

    QColor accent = packed != 0 ? QColor(GetRValue(packed), GetGValue(packed), GetBValue(packed))
                                : QColor(0x00, 0x78, 0xD4);

    float hue = 0.0f;
    float saturation = 0.0f;
    float lightness = 0.0f;
    accent.getHslF(&hue, &saturation, &lightness);
    if (lightness < 0.58f) {
        accent = QColor::fromHslF(hue < 0.0f ? 0.0f : hue, saturation, 0.58f);
    }
    return accent;
}

} // namespace bosun::platform