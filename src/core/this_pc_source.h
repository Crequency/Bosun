#pragma once

#include "core/bounded_worker.h"
#include "core/entry_source.h"
#include "core/location.h"

#include <QObject>
#include <QString>
#include <QStringList>
#include <QtGlobal>

#include <atomic>
#include <unordered_map>
#include <unordered_set>
#include <vector>

namespace bosun
{

/// 驱动器类型（与 Win32 DRIVE_* 对齐；None 表示不是驱动器条目）。
enum class ThisPcDriveKind
{
    None,
    Fixed,
    Removable,
    Network,
    Optical,
    RamDisk,
    Unknown
};

/// 「此电脑」的分组；行顺序固定：文件夹 → 设备 → 网络。
///
/// 与资源管理器对齐：设备组只放本地盘（Fixed/Removable/Optical/RamDisk）；
/// 有盘符的映射网络驱动器（DRIVE_REMOTE）和没有盘符的 UNC 一起放网络组。
enum class ThisPcGroup
{
    Folders,
    Devices,
    Network
};

/// Entry 里没有的「此电脑」专属列（卷标 / 文件系统 / 盘符 / 驱动器类型）。
struct ThisPcDriveInfo
{
    QString volumeLabel;
    QString fileSystem;
    QString driveLetter; ///< "C:"；非驱动器为空
    ThisPcDriveKind kind = ThisPcDriveKind::None;
    bool hasVolume = false;
    bool noMedia = false;
};

/// 卷信息缓存快照（盘符为键；卷序列号随值保存，用来区分"换了一张盘但盘符没变"）。
struct ThisPcCachedVolume
{
    QString label;
    QString fileSystem;
    quint32 serial = 0;
    qint64 totalSize = -1;
    qint64 freeSize = -1;
    bool hasVolume = false;
    bool noMedia = false;
    qint64 fetchedAtMs = 0; ///< QDateTime::currentMSecsSinceEpoch()；过期判定用
};

/// 「此电脑」的数据源（EntrySource 的 thispc: 实现）。
///
/// 为什么这些数据只能来自 Shell API，而不能用 FindFirstFile：
///  - 文件夹组的 6 个位置是 KnownFolder，真实路径可能被重定向（OneDrive、企业文件夹重定向、
///    甚至不在 C: 盘），只有 SHGetKnownFolderPath 能拿到当前用户这台机器上的真实路径；
///  - 显示名是 Shell 的本地化资源（"桌面" 而不是 "Desktop"），来自 SHGetFileInfo 的
///    SHGFI_DISPLAYNAME；目录名本身不带本地化信息；
///  - 驱动器需要卷标 / 文件系统（GetVolumeInformationW）、容量（GetDiskFreeSpaceExW）、
///    驱动器类型（GetDriveTypeW）——这些在文件系统枚举里根本不存在；
///  - 网络位置是 Shell 命名空间（WNetEnumResource / HKCU\Network），没有盘符路径。
///
/// ## 映射网络驱动器为什么会"永远不出现"（task-30 根因，保留说明）
/// 旧实现把所有非本地盘连同 UNC 枚举一起交给 worker，且等 worker 里
/// "逐个 GetVolumeInformationW + WNetEnumResource 全部返回"之后才一次性 append。
/// 映射盘在网线断开 / NAS 休眠 / SMB 超时时，GetVolumeInformationW(E:) 会阻塞十几秒甚至
/// 永久不返回；整批 append 永远到不了主线程，连已枚举的盘符也被一起拖住。
/// 现在：映射盘从 HKCU\Network（纯注册表，零网络 I/O）同步识别并立即占位；
/// 卷信息只用于"填数字"，走下面的缓存 + 异步回填。
///
/// ## 卷信息缓存（task-33 残留 B）
///  - 键：盘符（大写，如 "E:"）；值里同时存卷序列号，便于排查"换盘但盘符没变"。
///  - TTL：30 秒。未过期直接命中（0 阻塞、不发后台查询）；过期/缺失时先用占位值把条目
///    放出来，再交给 BoundedWorker 异步查询，结果回来更新缓存并重建条目 + 发 entryChanged。
///  - refresh() 会把 TTL 归零（标记过期），但仍然走异步回填，绝不同步等网络。
///  - 第一次打开时缓存为空，条目会先以占位名出现（"网络驱动器 (E:)"），毫秒级后补成
///    "Storage (E:)" 与容量；这是"此电脑秒开"的代价与收益。
///
/// ## 线程生命周期（task-33 残留 A）
/// 所有可能阻塞的调用都跑在 BoundedWorker 里：线程被登记，超时用 CancelSynchronousIo
/// 打断但绝不 detach；ThisPcSource 析构时 shutdown() → join（预算 1.5s，最后兜底
/// TerminateThread），保证退出过程中没有线程还在访问 Qt/CRT 对象。
class ThisPcSource : public EntrySource
{
    Q_OBJECT

public:
    explicit ThisPcSource(QObject *parent = nullptr);
    ~ThisPcSource() override;

    void open(const Location &location) override;
    void reload() override;
    void cancel() override;

    /// 手动刷新（U 盘插拔等）：缓存 TTL 归零后重新加载（异步回填，不阻塞）。
    Q_INVOKABLE void refresh();

    /// 行区间边界：[0, folderCount) 文件夹，[folderCount, folderCount+deviceCount) 设备，其余网络。
    int folderCount() const { return m_folderCount; }
    int deviceCount() const { return m_deviceCount; }
    ThisPcGroup groupAt(int row) const;

    /// 「此电脑」专属列。行越界返回默认值。
    ThisPcDriveInfo driveInfoAt(int row) const;
    Q_INVOKABLE QString volumeLabelAt(int row) const;
    Q_INVOKABLE QString fileSystemAt(int row) const;
    Q_INVOKABLE QString driveLetterAt(int row) const;
    /// 该行是不是网络位置（映射盘或 UNC）：UI 据此画绿色容量条 / 网络图标。
    Q_INVOKABLE bool isNetworkLocationAt(int row) const;
    /// 该行是不是有盘符的映射网络驱动器（区别于无盘符 UNC）。
    Q_INVOKABLE bool isMappingDriveAt(int row) const;

    /// 缓存诊断（探针/状态栏用）。
    quint64 cacheHitCount() const { return m_cacheHits; }
    quint64 cacheMissCount() const { return m_cacheMisses; }
    int cachedVolumeCount() const { return static_cast<int>(m_volumeCache.size()); }

signals:
    /// 分组边界 / 条目集合重建之后。
    void groupsChanged();
    /// 某行的异步数据（卷标/容量）回填了。当前实现会重建整表（EntrySource 只能追加），
    /// 重建后逐行发这个信号，方便将来换成定向 dataChanged。
    void entryChanged(int row);
    /// 设备集合变化（盘插拔）。当前没有常驻监听 WM_DEVICECHANGE，只在 refresh() 时发。
    void devicesChanged();

private:
    static constexpr qint64 kVolumeCacheTtlMs = 30000;
    static constexpr int kNetworkEnumerationTimeoutMs = 1500;

    struct DriveDescriptor
    {
        QString root;       ///< "C:\\"
        QString letter;     ///< "C:"
        ThisPcDriveKind kind = ThisPcDriveKind::None;
        QString remotePath; ///< 映射盘的 UNC；本地盘为空
    };

    void rebuildFolders();
    void rebuildDescriptors();
    void publish();
    void schedulePublish();
    void requestVolume(const DriveDescriptor &descriptor, quint64 generation);
    void commitVolume(quint64 generation, const QString &letter, const ThisPcCachedVolume &volume);
    void startNetworkEnumeration(quint64 generation);
    void finishNetwork(quint64 generation, const QStringList &paths);
    void expireVolumeCache();

    std::vector<Entry> m_folderEntries;
    std::vector<DriveDescriptor> m_descriptors;
    std::vector<Entry> m_networkExtras;

    std::vector<ThisPcDriveInfo> m_driveInfos; ///< 与 entries() 逐行对齐
    std::unordered_map<QString, ThisPcCachedVolume> m_volumeCache;
    std::unordered_set<QString> m_pendingVolumes;
    std::unordered_set<QString> m_changedLetters;

    int m_folderCount = 0;
    int m_deviceCount = 0;
    quint64 m_generation = 0;
    bool m_networkReady = false;
    bool m_publishScheduled = false;
    quint64 m_cacheHits = 0;
    quint64 m_cacheMisses = 0;
    std::atomic<bool> m_cancelled{false};

    BoundedWorker m_volumeWorker;
    BoundedWorker m_networkWorker;
};

} // namespace bosun
