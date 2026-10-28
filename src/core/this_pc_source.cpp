#include "core/this_pc_source.h"

#include <QDateTime>
#include <QDir>
#include <QFileInfo>
#include <QMetaObject>
#include <QSettings>
#include <QStringList>
#include <QThread>
#include <QTimer>

#include <windows.h>
#include <shlobj.h>
#include <winnetwk.h>

#include <algorithm>
#include <array>
#include <cstring>
#include <memory>
#include <utility>
#include <vector>

namespace bosun
{
namespace
{

qint64 nowMs()
{
    return QDateTime::currentMSecsSinceEpoch();
}

QString fromWide(const wchar_t *text)
{
    return text != nullptr ? QString::fromWCharArray(text) : QString();
}

/// Shell 的本地化显示名（"桌面" 而不是 "Desktop"）。目录名本身没有本地化信息。
QString shellDisplayName(const QString &path)
{
    const std::wstring wide = QDir::toNativeSeparators(path).toStdWString();
    SHFILEINFOW info{};
    if (SHGetFileInfoW(wide.c_str(), FILE_ATTRIBUTE_DIRECTORY, &info, sizeof(info),
                       SHGFI_DISPLAYNAME)
        != 0) {
        const QString name = fromWide(info.szDisplayName);
        if (!name.isEmpty()) {
            return name;
        }
    }
    return QFileInfo(path).fileName();
}

ThisPcDriveKind driveKindFromWin32(UINT type)
{
    switch (type) {
    case DRIVE_FIXED:
        return ThisPcDriveKind::Fixed;
    case DRIVE_REMOVABLE:
        return ThisPcDriveKind::Removable;
    case DRIVE_REMOTE:
        return ThisPcDriveKind::Network;
    case DRIVE_CDROM:
        return ThisPcDriveKind::Optical;
    case DRIVE_RAMDISK:
        return ThisPcDriveKind::RamDisk;
    default:
        return ThisPcDriveKind::Unknown;
    }
}

QString driveKindText(ThisPcDriveKind kind)
{
    switch (kind) {
    case ThisPcDriveKind::Fixed:
        return QStringLiteral("本地磁盘");
    case ThisPcDriveKind::Removable:
        return QStringLiteral("可移动磁盘");
    case ThisPcDriveKind::Network:
        return QStringLiteral("网络驱动器");
    case ThisPcDriveKind::Optical:
        return QStringLiteral("光盘驱动器");
    case ThisPcDriveKind::RamDisk:
        return QStringLiteral("内存盘");
    case ThisPcDriveKind::Unknown:
        return QStringLiteral("磁盘");
    case ThisPcDriveKind::None:
        break;
    }
    return QStringLiteral("磁盘");
}

/// FARPROC 与函数指针同宽，按位拷贝避免 -Wcast-function-type。
template <typename Function>
Function resolveFunction(HMODULE module, const char *name)
{
    const FARPROC address = GetProcAddress(module, name);
    Function function = nullptr;
    static_assert(sizeof(function) == sizeof(address), "FARPROC 必须与函数指针同宽");
    std::memcpy(&function, &address, sizeof(function));
    return function;
}

/// mpr.dll 不值得进 Bosun 的链接行（Qt 也没用到它），网络枚举走动态解析。
struct MprApi
{
    decltype(&WNetOpenEnumW) openEnum = nullptr;
    decltype(&WNetEnumResourceW) enumResource = nullptr;
    decltype(&WNetCloseEnum) closeEnum = nullptr;

    bool valid() const
    {
        return openEnum != nullptr && enumResource != nullptr && closeEnum != nullptr;
    }
};

const MprApi &mprApi()
{
    static const MprApi api = []() {
        MprApi result;
        const HMODULE module = LoadLibraryW(L"mpr.dll");
        if (module == nullptr) {
            return result;
        }
        result.openEnum = resolveFunction<decltype(&WNetOpenEnumW)>(module, "WNetOpenEnumW");
        result.enumResource =
            resolveFunction<decltype(&WNetEnumResourceW)>(module, "WNetEnumResourceW");
        result.closeEnum = resolveFunction<decltype(&WNetCloseEnum)>(module, "WNetCloseEnum");
        return result;
    }();
    return api;
}

/// 卷信息快照（在 BoundedWorker 线程里调用；不要在它外面等它）。
ThisPcCachedVolume queryVolumeSnapshot(const QString &root)
{
    ThisPcCachedVolume volume;
    volume.fetchedAtMs = nowMs();

    const std::wstring wideRoot = root.toStdWString();
    wchar_t label[MAX_PATH + 1]{};
    wchar_t fileSystem[64]{};
    DWORD serial = 0;
    DWORD maxComponent = 0;
    DWORD flags = 0;
    const BOOL hasVolume = GetVolumeInformationW(wideRoot.c_str(), label, MAX_PATH, &serial,
                                                 &maxComponent, &flags, fileSystem, 64);
    const DWORD volumeError = hasVolume != FALSE ? 0ul : GetLastError();
    volume.hasVolume = hasVolume != FALSE;
    volume.serial = static_cast<quint32>(serial);
    volume.noMedia = volume.hasVolume == false && volumeError == ERROR_NOT_READY;
    if (volume.hasVolume) {
        volume.label = fromWide(label);
        volume.fileSystem = fromWide(fileSystem);
    }

    ULARGE_INTEGER freeBytes{};
    ULARGE_INTEGER totalBytes{};
    ULARGE_INTEGER totalFreeBytes{};
    if (GetDiskFreeSpaceExW(wideRoot.c_str(), &freeBytes, &totalBytes, &totalFreeBytes) != FALSE) {
        volume.totalSize = static_cast<qint64>(totalBytes.QuadPart);
        volume.freeSize = static_cast<qint64>(totalFreeBytes.QuadPart);
    }
    return volume;
}

Entry makeEntry(const QString &name, const QString &stablePath, const QString &typeText,
                bool isDrive)
{
    Entry entry;
    entry.name = name;
    entry.path = stablePath;
    entry.typeText = typeText;
    entry.isDir = true;
    entry.isHidden = false;
    entry.isNavigable = true;
    entry.navigateTarget = Location::fs(stablePath).toUri();
    entry.size = -1;
    entry.attributes = FILE_ATTRIBUTE_DIRECTORY;
    entry.isDrive = isDrive;
    return entry;
}

Entry makeFolderEntry(const QString &path)
{
    const QString native = QDir::toNativeSeparators(path);
    return makeEntry(shellDisplayName(path), native, QStringLiteral("文件夹"), false);
}

/// 驱动器名规则（与资源管理器一致）：
///  有卷标：卷标 (C:)；无卷标可读：类型 (C:)；光驱无盘：光盘驱动器 (D:)；未格式化：C: (未格式化)
void applyVolume(Entry &entry, ThisPcDriveInfo &info, const ThisPcCachedVolume &volume)
{
    info.volumeLabel = volume.label;
    info.fileSystem = volume.fileSystem;
    info.hasVolume = volume.hasVolume;
    info.noMedia = volume.noMedia;
    entry.totalSize = volume.totalSize;
    entry.freeSize = volume.freeSize;

    if (volume.noMedia) {
        // 光驱空盘/读卡器空槽：保留类型名，不能报"未格式化"。
        entry.typeText = driveKindText(info.kind);
        entry.name = QStringLiteral("%1 (%2)").arg(entry.typeText, info.driveLetter);
        return;
    }
    if (!volume.hasVolume
        && (info.kind == ThisPcDriveKind::Fixed || info.kind == ThisPcDriveKind::Removable
            || info.kind == ThisPcDriveKind::RamDisk)) {
        entry.typeText = QStringLiteral("未格式化");
        entry.name = QStringLiteral("%1 (未格式化)").arg(info.driveLetter);
        return;
    }
    entry.typeText = driveKindText(info.kind);
    entry.name = !volume.label.isEmpty()
                     ? QStringLiteral("%1 (%2)").arg(volume.label, info.driveLetter)
                     : QStringLiteral("%1 (%2)").arg(entry.typeText, info.driveLetter);
}

/// 驱动器条目。映射盘的 path 用 UNC（UI 按路径形态分组：UNC → 网络、盘符根 → 设备），
/// navigateTarget 仍指向盘符根，打开行为不变。
Entry makeDriveEntry(const QString &root, ThisPcDriveKind kind, const QString &remotePath,
                     ThisPcDriveInfo &info, const ThisPcCachedVolume &volume)
{
    Entry entry = makeEntry(QString(), root, driveKindText(kind), true);
    entry.navigateTarget = Location::fs(root).toUri();
    applyVolume(entry, info, volume);
    if (!remotePath.isEmpty()) {
        entry.path = remotePath;
    }
    return entry;
}

QString normalizeRemotePath(const QString &remotePath)
{
    QString normalized = QDir::toNativeSeparators(remotePath.trimmed());
    while (normalized.size() > 2 && normalized.endsWith(QLatin1Char('\\'))) {
        normalized.chop(1);
    }
    return normalized;
}

/// HKCU\Network\<X>\RemotePath 是映射盘的持久化记录（纯注册表读取，零网络 I/O）。
/// 映射盘必须"同步出现"，所以不能为了判断它是不是网络盘去问 SMB。
QString mappedRemotePath(QChar letter)
{
    const QSettings network(QStringLiteral("HKEY_CURRENT_USER\\Network"),
                            QSettings::NativeFormat);
    const QStringList keys{letter.toUpper(), letter.toUpper() + QLatin1Char(':')};
    for (const QString &key : keys) {
        const QString remotePath =
            normalizeRemotePath(network.value(key + QStringLiteral("/RemotePath")).toString());
        if (!remotePath.isEmpty()) {
            return remotePath;
        }
    }
    return {};
}

/// 已记住的网络位置：WNetOpenEnum(RESOURCE_REMEMBERED) + HKCU\Network。
/// 没有网络/没有权限时返回空列表 —— 这是正常状态，不是错误。
/// 只在 BoundedWorker 线程里调用（WNet 在断网时同样会卡）。
QStringList enumerateNetworkPaths()
{
    QStringList paths;
    auto addPath = [&paths](const QString &remotePath) {
        const QString normalized = normalizeRemotePath(remotePath);
        if (normalized.isEmpty() || !normalized.startsWith(QStringLiteral("\\\\"))) {
            return;
        }
        for (const QString &existing : paths) {
            if (existing.compare(normalized, Qt::CaseInsensitive) == 0) {
                return;
            }
        }
        paths.append(normalized);
    };

    const MprApi &api = mprApi();
    if (api.valid()) {
        HANDLE enumeration = nullptr;
        if (api.openEnum(RESOURCE_REMEMBERED, RESOURCETYPE_DISK, 0, nullptr, &enumeration)
            == NO_ERROR) {
            std::array<BYTE, 16 * 1024> buffer{};
            for (;;) {
                DWORD count = 0xFFFFFFFF;
                DWORD size = static_cast<DWORD>(buffer.size());
                const DWORD result =
                    api.enumResource(enumeration, &count, buffer.data(), &size);
                if (result == ERROR_NO_MORE_ITEMS || result != NO_ERROR) {
                    break;
                }
                const auto *items = reinterpret_cast<const NETRESOURCEW *>(buffer.data());
                for (DWORD index = 0; index < count; ++index) {
                    const NETRESOURCEW &item = items[index];
                    // 有盘符的映射盘已经作为驱动器条目出现了，这里只要无盘符的 UNC。
                    if (item.lpLocalName != nullptr || item.lpRemoteName == nullptr) {
                        continue;
                    }
                    addPath(fromWide(item.lpRemoteName));
                }
                if (count == 0) {
                    break;
                }
            }
            api.closeEnum(enumeration);
        }
    }

    const DWORD driveMask = GetLogicalDrives();
    const QSettings network(QStringLiteral("HKEY_CURRENT_USER\\Network"),
                            QSettings::NativeFormat);
    for (const QString &connection : network.childGroups()) {
        const QString remotePath =
            network.value(connection + QStringLiteral("/RemotePath")).toString();
        if (remotePath.isEmpty()) {
            continue;
        }
        if (!connection.isEmpty()) {
            const ushort letter = connection.at(0).toUpper().unicode();
            if (letter >= 'A' && letter <= 'Z' && (driveMask & (1u << (letter - 'A'))) != 0) {
                continue;
            }
        }
        addPath(remotePath);
    }

    std::sort(paths.begin(), paths.end(), [](const QString &left, const QString &right) {
        return left.compare(right, Qt::CaseInsensitive) < 0;
    });
    return paths;
}

} // namespace

ThisPcSource::ThisPcSource(QObject *parent)
    : EntrySource(parent)
{
}

ThisPcSource::~ThisPcSource()
{
    m_cancelled.store(true);
    // 先关停所有登记过的后台线程：置 shutdown → CancelSynchronousIo → join（预算 1.5s）。
    // 这样退出过程中不会再有线程访问 Qt/CRT 对象（task-33 残留 A）。
    m_volumeWorker.shutdown();
    m_networkWorker.shutdown();
}

void ThisPcSource::open(const Location &location)
{
    setLocation(location);
    if (location.scheme != LocationScheme::ThisPc) {
        resetEntries();
        setFailed(QStringLiteral("不是「此电脑」位置：%1").arg(location.displayName));
        return;
    }
    reload();
}

void ThisPcSource::reload()
{
    if (m_cancelled.load()) {
        return;
    }
    const quint64 generation = ++m_generation;

    resetEntries();
    m_driveInfos.clear();
    m_folderEntries.clear();
    m_descriptors.clear();
    m_networkExtras.clear();
    // 注意：不清 m_pendingVolumes —— 上一次 reload 发出的卷查询可能还在后台跑，
    // 清掉会让同一个盘符重复排任务。它们的 commitVolume 会更新缓存（带 generation 守卫）。
    m_changedLetters.clear();
    m_folderCount = 0;
    m_deviceCount = 0;
    m_networkReady = false;
    setLoading();
    emit groupsChanged();

    rebuildFolders();
    rebuildDescriptors();
    publish();

    startNetworkEnumeration(generation);
    QTimer::singleShot(kNetworkEnumerationTimeoutMs, this, [this, generation]() {
        if (generation == m_generation && !m_networkReady && state() == State::Loading) {
            m_networkReady = true;
            setReady();
        }
    });
}

void ThisPcSource::refresh()
{
    // 手动刷新：缓存 TTL 归零，但仍走异步回填（绝不同步等网络）。
    expireVolumeCache();
    emit devicesChanged();
    reload();
}

void ThisPcSource::cancel()
{
    m_volumeWorker.cancelAll();
    m_networkWorker.cancelAll();
    if (state() == State::Loading) {
        setReady();
    }
}

void ThisPcSource::rebuildFolders()
{
    // 6 个 KnownFolder（不含个人目录：Explorer 的此电脑没有这一项）。
    const std::array<const KNOWNFOLDERID *, 6> knownFolders{
        &FOLDERID_Desktop, &FOLDERID_Downloads, &FOLDERID_Documents,
        &FOLDERID_Pictures, &FOLDERID_Music, &FOLDERID_Videos,
    };
    for (const KNOWNFOLDERID *folderId : knownFolders) {
        PWSTR rawPath = nullptr;
        if (FAILED(SHGetKnownFolderPath(*folderId, KF_FLAG_DEFAULT, nullptr, &rawPath))) {
            continue;
        }
        const QString path = QDir::cleanPath(fromWide(rawPath));
        CoTaskMemFree(rawPath);
        if (path.isEmpty() || !QFileInfo(path).isDir()) {
            continue; // 被策略隐藏或路径失效：资源管理器同样不显示
        }
        m_folderEntries.push_back(makeFolderEntry(path));
    }
}

void ThisPcSource::rebuildDescriptors()
{
    std::vector<DriveDescriptor> devices;
    std::vector<DriveDescriptor> network;
    const DWORD driveMask = GetLogicalDrives();
    for (int index = 0; index < 26; ++index) {
        if ((driveMask & (1u << index)) == 0) {
            continue;
        }
        const QChar letter = QChar(static_cast<char16_t>(L'A' + index));
        wchar_t root[4]{static_cast<wchar_t>(L'A' + index), L':', L'\\', L'\0'};
        const QString rootPath = QString::fromWCharArray(root);
        const QString letterText = QString::fromWCharArray(root, 2);

        const QString remotePath = mappedRemotePath(letter);
        if (!remotePath.isEmpty()) {
            DriveDescriptor descriptor;
            descriptor.root = rootPath;
            descriptor.letter = letterText;
            descriptor.kind = ThisPcDriveKind::Network;
            descriptor.remotePath = remotePath;
            network.push_back(std::move(descriptor));
            continue;
        }

        const UINT type = GetDriveTypeW(root);
        if (type == DRIVE_NO_ROOT_DIR) {
            continue;
        }
        DriveDescriptor descriptor;
        descriptor.root = rootPath;
        descriptor.letter = letterText;
        descriptor.kind = driveKindFromWin32(type);
        if (type == DRIVE_REMOTE) {
            // 没进注册表的临时映射：仍然是网络盘，只是没有持久化路径可显示。
            network.push_back(std::move(descriptor));
        } else {
            devices.push_back(std::move(descriptor));
        }
    }

    m_descriptors = std::move(devices);
    m_deviceCount = static_cast<int>(m_descriptors.size());
    for (DriveDescriptor &descriptor : network) {
        m_descriptors.push_back(std::move(descriptor));
    }
}

void ThisPcSource::publish()
{
    m_publishScheduled = false;
    if (m_cancelled.load()) {
        return;
    }

    std::vector<Entry> entries;
    std::vector<ThisPcDriveInfo> infos;
    entries.reserve(m_folderEntries.size() + m_descriptors.size() + m_networkExtras.size());
    infos.reserve(entries.capacity());

    for (const Entry &folder : m_folderEntries) {
        entries.push_back(folder);
        infos.push_back(ThisPcDriveInfo{});
    }
    m_folderCount = static_cast<int>(entries.size());

    const qint64 now = nowMs();
    std::unordered_map<QString, int> rowsByLetter;
    for (const DriveDescriptor &descriptor : m_descriptors) {
        ThisPcDriveInfo info;
        info.kind = descriptor.kind;
        info.driveLetter = descriptor.letter;

        ThisPcCachedVolume volume;
        const auto cached = m_volumeCache.find(descriptor.letter);
        if (cached != m_volumeCache.end()) {
            volume = cached->second;
            const bool fresh = now - volume.fetchedAtMs < kVolumeCacheTtlMs;
            if (fresh) {
                ++m_cacheHits;
            } else {
                requestVolume(descriptor, m_generation); // 过期：先用旧值显示，同时异步刷新
            }
        } else {
            requestVolume(descriptor, m_generation); // 首次：占位 + 异步回填
        }

        Entry entry = makeDriveEntry(descriptor.root, descriptor.kind, descriptor.remotePath,
                                     info, volume);
        rowsByLetter.insert({descriptor.letter, static_cast<int>(entries.size())});
        entries.push_back(std::move(entry));
        infos.push_back(std::move(info));
    }

    for (const Entry &extra : m_networkExtras) {
        entries.push_back(extra);
        infos.push_back(ThisPcDriveInfo{});
    }

    resetEntries();
    m_driveInfos = std::move(infos);
    appendEntries(std::move(entries));
    emit groupsChanged();

    for (const QString &letter : m_changedLetters) {
        const auto row = rowsByLetter.find(letter);
        if (row != rowsByLetter.end()) {
            emit entryChanged(row->second);
        }
    }
    m_changedLetters.clear();
}

void ThisPcSource::schedulePublish()
{
    if (m_publishScheduled || m_cancelled.load()) {
        return;
    }
    m_publishScheduled = true;
    QTimer::singleShot(0, this, [this]() {
        if (!m_cancelled.load()) {
            publish();
        }
    });
}

void ThisPcSource::requestVolume(const DriveDescriptor &descriptor, quint64 generation)
{
    if (m_pendingVolumes.find(descriptor.letter) != m_pendingVolumes.end()) {
        return;
    }
    if (m_volumeWorker.shutdownRequested()) {
        return;
    }
    m_pendingVolumes.insert(descriptor.letter);
    ++m_cacheMisses;

    const QString root = descriptor.root;
    const QString letter = descriptor.letter;
    m_volumeWorker.start([this, generation, letter, root]() {
        if (m_volumeWorker.shutdownRequested()) {
            return;
        }
        const ThisPcCachedVolume volume = queryVolumeSnapshot(root);
        QMetaObject::invokeMethod(
            this,
            [this, generation, letter, volume]() { commitVolume(generation, letter, volume); },
            Qt::QueuedConnection);
    });
}

void ThisPcSource::commitVolume(quint64 generation, const QString &letter,
                                const ThisPcCachedVolume &volume)
{
    m_pendingVolumes.erase(letter);
    m_volumeCache[letter] = volume;

    if (m_cancelled.load() || generation != m_generation) {
        return; // 过期结果只进缓存，不刷新当前列表
    }
    m_changedLetters.insert(letter);
    schedulePublish();
}

void ThisPcSource::expireVolumeCache()
{
    for (auto &entry : m_volumeCache) {
        entry.second.fetchedAtMs = 0;
    }
}

void ThisPcSource::startNetworkEnumeration(quint64 generation)
{
    if (m_networkWorker.shutdownRequested()) {
        return;
    }
    m_networkWorker.start([this, generation]() {
        if (m_networkWorker.shutdownRequested()) {
            return;
        }
        const QStringList paths = enumerateNetworkPaths();
        QMetaObject::invokeMethod(
            this,
            [this, generation, paths]() { finishNetwork(generation, paths); },
            Qt::QueuedConnection);
    });
}

void ThisPcSource::finishNetwork(quint64 generation, const QStringList &paths)
{
    if (generation != m_generation || m_cancelled.load()) {
        return;
    }
    m_networkExtras.clear();
    for (const QString &path : paths) {
        bool alreadyListed = false;
        for (const DriveDescriptor &descriptor : m_descriptors) {
            if (!descriptor.remotePath.isEmpty()
                && descriptor.remotePath.compare(path, Qt::CaseInsensitive) == 0) {
                alreadyListed = true; // 映射盘已经作为 E: 出现在网络组，不重复列同一个共享
                break;
            }
        }
        if (alreadyListed) {
            continue;
        }
        m_networkExtras.push_back(makeEntry(path, path, QStringLiteral("网络位置"), false));
    }
    m_networkReady = true;
    publish();
    setReady();
}

ThisPcGroup ThisPcSource::groupAt(int row) const
{
    if (row < m_folderCount) {
        return ThisPcGroup::Folders;
    }
    if (row < m_folderCount + m_deviceCount) {
        return ThisPcGroup::Devices;
    }
    return ThisPcGroup::Network;
}

ThisPcDriveInfo ThisPcSource::driveInfoAt(int row) const
{
    if (row < 0 || row >= static_cast<int>(m_driveInfos.size())) {
        return {};
    }
    return m_driveInfos[static_cast<size_t>(row)];
}

QString ThisPcSource::volumeLabelAt(int row) const
{
    return driveInfoAt(row).volumeLabel;
}

QString ThisPcSource::fileSystemAt(int row) const
{
    return driveInfoAt(row).fileSystem;
}

QString ThisPcSource::driveLetterAt(int row) const
{
    return driveInfoAt(row).driveLetter;
}

bool ThisPcSource::isNetworkLocationAt(int row) const
{
    return groupAt(row) == ThisPcGroup::Network;
}

bool ThisPcSource::isMappingDriveAt(int row) const
{
    return driveInfoAt(row).kind == ThisPcDriveKind::Network;
}

} // namespace bosun
