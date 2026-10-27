#pragma once

#include <QColor>
#include <QString>
#include <QVector>

namespace bosun::platform
{

/// 一个逻辑驱动器的身份与容量。
///
/// capacityKnown=false 不是错误：空光驱、没插卡的读卡器、离线网络盘都拿不到容量，
/// 展示层据此不画进度条，而不是画一条骗人的 0%。
struct DriveInfo
{
    QString rootPath;    ///< 带尾反斜杠的根，如 "C:\\"
    QString letter;      ///< 盘符，如 "C:"
    QString label;       ///< 卷标；空卷标按驱动器类型兜底成"本地磁盘"之类
    QString displayName; ///< 一行显示用的 "系统 (C:)"
    QString iconKey;     ///< shell 图标 key（"drive-C"）：磁盘/可移动/光驱的真实类型图标
    quint64 totalBytes = 0;
    quint64 availableBytes = 0; ///< 当前用户可用（受磁盘配额影响）
    quint64 usedBytes = 0;
    bool capacityKnown = false;
};

/// 枚举本机所有逻辑驱动器并读取容量（GetDiskFreeSpaceExW）。
///
/// 这个函数只取数，不做 UI 决策；**但它可能长时间阻塞**：映射网络盘在链路断开时
/// GetDiskFreeSpaceExW 会卡到 SMB 超时才返回（可达数十秒）。调用方必须放到后台
/// 线程（见 SystemPlaces::refreshDrives），不要在 GUI 线程直接调。
///
/// usedBytes 用 total - 当前用户可用，而不是 total - 总空闲：磁盘配额下"总空闲"
/// 含别人没用的空间，资源管理器显示的"已用"同样按当前用户可用算。
QVector<DriveInfo> queryDrives();

/// 已用比例 0..1；容量未知返回 -1，调用方据此隐藏进度条。
double usedRatio(const DriveInfo &drive);

/// 容量条的告警档位，阈值集中在这里而不是 QML 里。
///
/// 为什么放在 C++：颜色是表现层的事（QML 管），但"多少算满"是产品规则，放在这里
/// 才能被探针逐档验证——本轮不允许模拟鼠标，UI 上的橙黄/红没法点出来看。
enum class UsageLevel
{
    Normal,   ///< < 85%：系统强调色
    High,     ///< ≥ 85%：橙黄
    Critical  ///< ≥ 95%：红
};

/// 已用比例 → 档位。比例未知（-1）按 Normal 处理：进度条本身不画。
UsageLevel usageLevel(double ratio);

/// 1024 进制的人类可读容量，单位与资源管理器一致。
/// 小于 10 保留两位、小于 100 保留一位、更大取整：192 GB 写成 191.7 GB 反而难读。
/// 末位**截断**而不是四舍五入：资源管理器自己就是截断，1861.9 GiB 它显示 1.81 TB，
/// 四舍五入会变成 1.82 TB，用户对着两个窗口看会发现对不上。
QString formatBytes(quint64 bytes);

/// 系统强调色（HKCU\Software\Microsoft\Windows\DWM\AccentColor，ABGR）。
///
/// 不用 DwmGetColorizationColor：它返回的是叠加"透明效果"混合后的颜色，和设置里
/// 的色板对不上。强调色在深色面板上直接用会偏暗（Win11 深色模式自己也是用 light2
/// 变体），所以按 HSL 把亮度抬到 0.58，色相与饱和度保持不变——只影响进度条这类
/// 细线的可读性，不改变"这是系统强调色"的事实。
QColor systemAccentColor();

} // namespace bosun::platform