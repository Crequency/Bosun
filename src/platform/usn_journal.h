#pragma once

#include <QString>

#include <atomic>
#include <functional>

namespace bosun::platform {

/// 进程是否以提权状态运行（UAC 完整令牌）。
///
/// USN 路线要用 GENERIC_READ 打开 \\.\C: 这种卷句柄，普通令牌必然 ERROR_ACCESS_DENIED。
/// 与其逐个卷试错再把看不懂的错误码丢到状态栏，不如先问一次令牌，直接决定走哪条路线。
bool isProcessElevated();

/// 卷是否是 NTFS：USN 日志只存在于 NTFS，FAT32/exFAT/ReFS 上 FSCTL_ENUM_USN_DATA 无效。
bool isNtfsVolume(const QString &volumeRoot);

/// 一条 USN 记录的上层视图。
///
/// Windows 的属性位和删除标记在这里就翻译成 bool：core 层不该为了读一个标志位去 include windows.h，
/// 也避免把「哪些记录该丢弃」的判定散落到两处。
struct UsnRecordView
{
    quint64 frn = 0;        ///< 文件引用号，卷内唯一
    quint64 parentFrn = 0;  ///< 父目录的文件引用号
    quint64 usn = 0;        ///< 日志序号：同一 FRN 的多条记录里，越大的越新
    bool isDirectory = false;
    bool isReparsePoint = false; ///< junction / 符号链接，不深入，否则会绕成环
    bool deleted = false;        ///< 该 FRN 的最后一条记录是删除，直接丢弃
    const char16_t *name = nullptr; ///< 只在回调期间有效
    int nameLength = 0;             ///< UTF-16 码元数
};

struct UsnEnumResult
{
    bool ok = false;
    bool cancelled = false;
    quint64 records = 0;
    QString error; ///< 面向用户的中文原因
};

/// 用 FSCTL_ENUM_USN_DATA 顺序拉取整个卷的 USN_RECORD_V2 流，逐条回调。
///
/// 只读卷句柄、不改日志、不写盘；调用前应先用 isProcessElevated() 判断有没有机会成功。
/// 关键限制：USN_RECORD 里没有文件大小，所以这条路线产出的条目 size 只能是「未知」——
/// 想要准确大小就得逐文件打开，那是几十万次 IO，比遍历还慢，不值得。
UsnEnumResult enumerateVolume(const QString &volumeRoot,
                              const std::function<void(const UsnRecordView &)> &sink,
                              const std::atomic_bool *cancel);

} // namespace bosun::platform
