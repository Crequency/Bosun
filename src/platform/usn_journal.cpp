#include "platform/usn_journal.h"

#include <QDir>
#include <QString>

#include <windows.h>
#include <winioctl.h>

#include <cstddef>
#include <cstring>
#include <limits>
#include <vector>

namespace bosun::platform {
namespace {

// MinGW-w64 13.1 的 winioctl.h 只提供 V0 结构体的非版本化名字，没有 ntifs.h。
// MFT_ENUM_DATA 与 MFT_ENUM_DATA_V0、USN_RECORD 与 USN_RECORD_V2 的布局逐字段一致，
// 内核只认二进制布局，所以这里直接用别名，不为了好看去抄一份结构体定义。
using MftEnumDataV0 = MFT_ENUM_DATA;
using UsnRecordV2 = USN_RECORD;

/// USN_RECORD 头部（不含变长文件名）的长度，用来做记录长度的下限校验。
constexpr DWORD kUsnRecordHeaderBytes = DWORD(offsetof(USN_RECORD, FileName));

QString volumeDevicePath(const QString &volumeRoot)
{
    // "C:\\" 或 "C:/" → "\\\\.\\C:"，卷句柄不能带尾部反斜杠。
    QString native = QDir::toNativeSeparators(volumeRoot);
    if (native.size() >= 2 && native.at(1) == QLatin1Char(':')) {
        return QStringLiteral("\\\\.") + QLatin1Char('\\') + native.left(2);
    }
    return native;
}

QString describeVolumeError(DWORD error, const QString &volumeRoot)
{
    switch (error) {
    case ERROR_ACCESS_DENIED:
        return QStringLiteral("读取 %1 的 USN 日志需要管理员权限").arg(volumeRoot);
    case ERROR_INVALID_FUNCTION:
    case ERROR_INVALID_PARAMETER:
        return QStringLiteral("%1 不是 NTFS 卷，没有 USN 日志").arg(volumeRoot);
    case ERROR_JOURNAL_NOT_ACTIVE:
    case ERROR_JOURNAL_DELETE_IN_PROGRESS:
        return QStringLiteral("%1 的 USN 日志未启用").arg(volumeRoot);
    case ERROR_HANDLE_EOF:
        return QStringLiteral("%1 的 USN 日志已读完").arg(volumeRoot);
    default:
        return QStringLiteral("读取 %1 的 USN 日志失败，错误码 %2").arg(volumeRoot).arg(error);
    }
}

} // namespace

bool isProcessElevated()
{
    HANDLE token = nullptr;
    if (OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &token) == 0) {
        return false;
    }

    TOKEN_ELEVATION elevation{};
    DWORD returned = 0;
    const BOOL ok = GetTokenInformation(token, TokenElevation, &elevation, sizeof(elevation), &returned);
    CloseHandle(token);
    return ok != 0 && elevation.TokenIsElevated != 0;
}

bool isNtfsVolume(const QString &volumeRoot)
{
    QString native = QDir::toNativeSeparators(volumeRoot);
    if (native.size() == 2 && native.at(1) == QLatin1Char(':')) {
        native += QLatin1Char('\\');
    }

    wchar_t filesystem[MAX_PATH + 1] = {};
    if (GetVolumeInformationW(reinterpret_cast<LPCWSTR>(native.utf16()), nullptr, 0, nullptr, nullptr,
                              nullptr, filesystem, MAX_PATH)
        == 0) {
        return false;
    }
    return QString::fromWCharArray(filesystem).compare(QStringLiteral("NTFS"), Qt::CaseInsensitive) == 0;
}

UsnEnumResult enumerateVolume(const QString &volumeRoot,
                              const std::function<void(const UsnRecordView &)> &sink,
                              const std::atomic_bool *cancel)
{
    UsnEnumResult result;

    const QString devicePath = volumeDevicePath(volumeRoot);
    HANDLE volume = CreateFileW(reinterpret_cast<LPCWSTR>(devicePath.utf16()), GENERIC_READ,
                                FILE_SHARE_READ | FILE_SHARE_WRITE, nullptr, OPEN_EXISTING, 0, nullptr);
    if (volume == INVALID_HANDLE_VALUE) {
        result.error = describeVolumeError(GetLastError(), volumeRoot);
        return result;
    }

    MftEnumDataV0 enumData{};
    enumData.StartFileReferenceNumber = 0;
    enumData.LowUsn = 0;
    enumData.HighUsn = std::numeric_limits<qint64>::max();

    // 1MB 一次：内核按 100~200 字节一条记录，一次能回几千条，系统调用开销可以忽略。
    constexpr DWORD bufferBytes = 1u << 20;
    std::vector<BYTE> buffer(bufferBytes, 0);

    for (;;) {
        if (cancel != nullptr && cancel->load(std::memory_order_relaxed)) {
            result.cancelled = true;
            break;
        }

        DWORD returned = 0;
        if (DeviceIoControl(volume, FSCTL_ENUM_USN_DATA, &enumData, sizeof(enumData), buffer.data(),
                            bufferBytes, &returned, nullptr)
            == 0) {
            const DWORD error = GetLastError();
            if (error == ERROR_HANDLE_EOF) {
                result.ok = true;
                break;
            }
            result.error = describeVolumeError(error, volumeRoot);
            break;
        }

        if (returned <= sizeof(USN)) {
            result.ok = true;
            break;
        }

        const BYTE *cursor = buffer.data();
        const BYTE *end = buffer.data() + returned;

        // 前 8 字节是下一次调用要用的起始 FRN，真正的记录从它后面开始。
        USN nextStart = 0;
        std::memcpy(&nextStart, cursor, sizeof(nextStart));
        enumData.StartFileReferenceNumber = nextStart;
        cursor += sizeof(USN);

        while (cursor + sizeof(DWORD) <= end) {
            DWORD recordLength = 0;
            std::memcpy(&recordLength, cursor, sizeof(recordLength));
            if (recordLength < kUsnRecordHeaderBytes || cursor + recordLength > end) {
                break;
            }

            const auto *record = reinterpret_cast<const USN_RECORD *>(cursor);
            if (record->MajorVersion == 2) { // V2 是唯一宽泛可用的版本，V3（128 位 FRN）不读
                const auto *v2 = reinterpret_cast<const UsnRecordV2 *>(cursor);
                UsnRecordView view;
                view.frn = v2->FileReferenceNumber;
                view.parentFrn = v2->ParentFileReferenceNumber;
                view.usn = v2->Usn;
                view.isDirectory = (v2->FileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0;
                view.isReparsePoint = (v2->FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0;
                // 属性为 0 基本是已删除/待复用的 MFT 槽位；带上 FILE_DELETE 的也一样。
                view.deleted = (v2->Reason & USN_REASON_FILE_DELETE) != 0 || v2->FileAttributes == 0;
                view.name = reinterpret_cast<const char16_t *>(cursor + v2->FileNameOffset);
                view.nameLength = int(v2->FileNameLength / sizeof(WCHAR));
                sink(view);
                ++result.records;
            }

            cursor += recordLength;
        }
    }

    CloseHandle(volume);
    return result;
}

} // namespace bosun::platform
