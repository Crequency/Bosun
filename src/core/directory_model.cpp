#include "core/directory_model.h"

#include "core/file_utils.h"
#include "core/fs_source.h"
#include "core/this_pc_source.h"

#include <QDir>
#include <QMetaObject>

#include <algorithm>
#include <utility>

using namespace bosun;

DirectoryModel::DirectoryModel(QObject *parent)
    : QAbstractListModel(parent)
{
}

DirectoryModel::~DirectoryModel()
{
    // 源是 this 的子对象，析构顺序由 QObject 决定；这里先让后台枚举停下来，
    // 否则工作线程可能在 QObject 析构之后还往缓冲里写（缓冲是 shared_ptr，不会崩，
    // 但继续扫目录纯属浪费 IO）。
    if (m_source != nullptr) {
        m_source->cancel();
    }
    // 排序线程必须在 QObject 销毁前收掉：它回调里会 emit 信号。
    ++m_rebuildGeneration;
    if (m_rebuildThread.joinable()) {
        m_rebuildThread.join();
    }
}

int DirectoryModel::rowCount(const QModelIndex &parent) const
{
    if (parent.isValid()) {
        return 0;
    }
    return int(m_visible.size());
}

const Entry *DirectoryModel::entryAt(int row) const
{
    if (m_source == nullptr || row < 0 || row >= int(m_visible.size())) {
        return nullptr;
    }
    const std::vector<Entry> &entries = m_source->entries();
    const int index = m_visible[static_cast<size_t>(row)];
    if (index < 0 || index >= int(entries.size())) {
        return nullptr;
    }
    return &entries[static_cast<size_t>(index)];
}

QVariant DirectoryModel::data(const QModelIndex &index, int role) const
{
    if (!index.isValid()) {
        return {};
    }
    const Entry *entry = entryAt(index.row());
    if (entry == nullptr) {
        return {};
    }

    switch (role) {
    case Qt::DisplayRole:
    case NameRole:
        return entry->name;
    case PathRole:
        return entry->path;
    case SizeRole:
        return entry->size;
    case SizeTextRole:
        return entry->isDir ? QString() : formatSize(entry->size);
    case ModifiedRole:
        return entry->modified;
    case ModifiedTextRole:
        return formatDateTime(entry->modified);
    case IsDirRole:
        return entry->isDir;
    case ExtensionRole:
        return entry->extension;
    case HiddenRole:
        return entry->isHidden;
    case TypeTextRole:
        return entry->typeText;
    case IsImageRole:
        return !entry->isDir && isImageExtension(entry->extension);
    case IsLinkRole:
        // 快捷方式在文件系统层面不是重解析点，但列表里要和符号链接一样戴角标。
        return entry->isSymlink || entry->extension == QLatin1String("lnk");
    case NavigableRole:
        return entry->isNavigable;
    case NavigateTargetRole:
        return entry->navigateTarget;
    case TotalSizeRole:
        return entry->totalSize;
    case FreeSizeRole:
        return entry->freeSize;
    default:
        return {};
    }
}

QHash<int, QByteArray> DirectoryModel::roleNames() const
{
    return {
        {NameRole, QByteArrayLiteral("name")},
        {PathRole, QByteArrayLiteral("path")},
        {SizeRole, QByteArrayLiteral("size")},
        {SizeTextRole, QByteArrayLiteral("sizeText")},
        {ModifiedRole, QByteArrayLiteral("modified")},
        {ModifiedTextRole, QByteArrayLiteral("modifiedText")},
        {IsDirRole, QByteArrayLiteral("isDir")},
        {ExtensionRole, QByteArrayLiteral("extension")},
        {HiddenRole, QByteArrayLiteral("hidden")},
        {TypeTextRole, QByteArrayLiteral("typeText")},
        {IsImageRole, QByteArrayLiteral("isImage")},
        {IsLinkRole, QByteArrayLiteral("isLink")},
        {NavigableRole, QByteArrayLiteral("navigable")},
        {NavigateTargetRole, QByteArrayLiteral("navigateTarget")},
        {TotalSizeRole, QByteArrayLiteral("totalSize")},
        {FreeSizeRole, QByteArrayLiteral("freeSize")},
    };
}

void DirectoryModel::setPath(const QString &path)
{
    setLocation(Location::fs(path));
}

void DirectoryModel::setLocation(const Location &location)
{
    if (location == m_location) {
        return;
    }

    m_location = location;
    const QString newPath =
        location.scheme == LocationScheme::Fs ? location.path : location.displayName;
    if (newPath != m_path) {
        m_path = newPath;
        emit pathChanged();
    }
    emit locationChanged();

    // 换位置先把上一轮的排序结果作废：后台线程可能还在算旧目录的顺序。
    ++m_rebuildGeneration;
    m_rebuildQueued = false;

    if (!location.isValid()) {
        if (m_source != nullptr) {
            m_source->cancel();
        }
        beginResetModel();
        m_visible.clear();
        endResetModel();
        emit countChanged();
        return;
    }

    // 统计口径从「开始打开」算起：首帧 = 第一批行到达，全量 = Source 报 Ready。
    m_loadClock.start();
    m_firstBatchMs = 0;
    m_loadMs = 0;
    m_sortMs = 0;
    m_firstBatchSeen = false;
    emit loadStatsChanged();

    ensureSource(location.scheme);
    m_source->open(location);
}

void DirectoryModel::ensureSource(LocationScheme scheme)
{
    if (m_source != nullptr && m_source->location().scheme == scheme) {
        return;
    }
    if (m_source != nullptr) {
        m_source->cancel();
        m_source->deleteLater();
        m_source = nullptr;
    }
    attachSource(createSource(scheme));
}

EntrySource *DirectoryModel::createSource(LocationScheme scheme)
{
    switch (scheme) {
    case LocationScheme::Fs:
        return new FsSource(this);
    case LocationScheme::ThisPc:
        return new ThisPcSource(this);
    case LocationScheme::Recycle:
    case LocationScheme::Search:
        // W3.7 / 搜索面板落地前先用占位源：打开后进入 Failed 并给出「暂不支持」。
        return new UnimplementedSource(this);
    }
    return new UnimplementedSource(this);
}

void DirectoryModel::attachSource(EntrySource *source)
{
    m_source = source;
    emit sourceChanged();
    source->setShowHidden(m_showHidden);
    connect(source, &EntrySource::reset, this, &DirectoryModel::handleSourceReset);
    connect(source, &EntrySource::rowsInserted, this,
            &DirectoryModel::handleSourceRowsInserted);
    connect(source, &EntrySource::stateChanged, this,
            &DirectoryModel::handleSourceStateChanged);
}

void DirectoryModel::handleSourceReset()
{
    // 一轮加载开始：整表作废。排序结果也要一起作废（后台可能还在算旧内容）。
    ++m_rebuildGeneration;
    m_rebuildQueued = false;
    beginResetModel();
    m_visible.clear();
    endResetModel();
    emit countChanged();
}

void DirectoryModel::handleSourceRowsInserted(int first, int last)
{
    if (m_source == nullptr || last < first) {
        return;
    }

    if (!m_firstBatchSeen) {
        m_firstBatchSeen = true;
        m_firstBatchMs = int(m_loadClock.elapsed());
        emit loadStatsChanged();
    }

    if (!m_filter.isEmpty()) {
        // 有名称过滤时无法「尾部追加」：过滤命中的新条目会插在中间，交给后台重建。
        requestRebuild();
        return;
    }

    const int added = last - first + 1;
    const int offset = int(m_visible.size());
    beginInsertRows(QModelIndex(), offset, offset + added - 1);
    for (int index = first; index <= last; ++index) {
        m_visible.push_back(index);
    }
    endInsertRows();
    emit countChanged();
}

void DirectoryModel::handleSourceStateChanged()
{
    const EntrySource::State state =
        m_source != nullptr ? m_source->state() : EntrySource::State::Idle;

    const bool loading = state == EntrySource::State::Loading;
    if (loading != m_loading) {
        m_loading = loading;
        emit loadingChanged();
    }

    const QString error = m_source != nullptr ? m_source->errorString() : QString();
    if (error != m_errorString) {
        m_errorString = error;
        emit errorStringChanged();
    }

    if (state == EntrySource::State::Ready || state == EntrySource::State::Failed) {
        if (state == EntrySource::State::Ready) {
            m_loadMs = int(m_loadClock.elapsed());
        }
        // 收尾统一排序/过滤（后台线程），用户看到的第一帧本来可以是到达顺序。
        requestRebuild();
        emit loadStatsChanged();
    }
}

bool DirectoryModel::isNavigableAt(int row) const
{
    const Entry *entry = entryAt(row);
    return entry != nullptr && entry->isNavigable;
}

QString DirectoryModel::navigateTargetAt(int row) const
{
    const Entry *entry = entryAt(row);
    if (entry == nullptr) {
        return {};
    }
    return entry->navigateTarget.isEmpty() ? Location::fs(entry->path).toUri()
                                           : entry->navigateTarget;
}

void DirectoryModel::setShowHidden(bool enabled)
{
    if (m_showHidden == enabled) {
        return;
    }
    m_showHidden = enabled;
    emit showHiddenChanged();
    if (m_source != nullptr) {
        m_source->setShowHidden(enabled);
    }
}

void DirectoryModel::setSortKey(const QString &key)
{
    if (m_sortKey == key) {
        return;
    }
    m_sortKey = key;
    emit sortKeyChanged();
    requestRebuild();
}

void DirectoryModel::setSortDescending(bool enabled)
{
    if (m_sortDescending == enabled) {
        return;
    }
    m_sortDescending = enabled;
    emit sortDescendingChanged();
    requestRebuild();
}

void DirectoryModel::setFilter(const QString &text)
{
    if (m_filter == text) {
        return;
    }
    m_filter = text;
    emit filterChanged();
    requestRebuild();
}

void DirectoryModel::sortBy(const QString &key, bool descending)
{
    const bool keyChanged = m_sortKey != key;
    const bool orderChanged = m_sortDescending != descending;
    m_sortKey = key;
    m_sortDescending = descending;
    if (keyChanged) {
        emit sortKeyChanged();
    }
    if (orderChanged) {
        emit sortDescendingChanged();
    }
    requestRebuild();
}

QString DirectoryModel::pathAt(int row) const
{
    const Entry *entry = entryAt(row);
    return entry != nullptr ? entry->path : QString();
}

QString DirectoryModel::nameAt(int row) const
{
    const Entry *entry = entryAt(row);
    return entry != nullptr ? entry->name : QString();
}

int DirectoryModel::indexOfPath(const QString &path) const
{
    if (m_source == nullptr) {
        return -1;
    }
    const std::vector<Entry> &entries = m_source->entries();
    for (size_t row = 0; row < m_visible.size(); ++row) {
        const int index = m_visible[row];
        if (index < 0 || index >= int(entries.size())) {
            continue;
        }
        if (entries[static_cast<size_t>(index)].path.compare(path, Qt::CaseInsensitive) == 0) {
            return int(row);
        }
    }
    return -1;
}

bool DirectoryModel::isDirAt(int row) const
{
    const Entry *entry = entryAt(row);
    return entry != nullptr && entry->isDir;
}

QString DirectoryModel::parentPath() const
{
    if (m_location.scheme != LocationScheme::Fs) {
        return {};
    }
    return bosun::parentPath(m_location.path);
}

void DirectoryModel::reload()
{
    if (m_source == nullptr || !m_location.isValid()) {
        return;
    }
    m_source->open(m_location);
}

void DirectoryModel::requestRebuild()
{
    if (m_source == nullptr) {
        return;
    }
    if (m_rebuildRunning) {
        // 已经有后台任务在算：记一笔，等它落地后用最新参数再跑一次。
        m_rebuildQueued = true;
        return;
    }

    m_rebuildRunning = true;
    const quint64 generation = ++m_rebuildGeneration;
    m_sortClock.start();

    std::vector<SortKey> keys = snapshotKeys();
    const QString filter = m_filter;
    const QString sortKey = m_sortKey;
    const bool descending = m_sortDescending;

    m_rebuildThread = std::thread([this, keys = std::move(keys), filter, sortKey, descending,
                                   generation]() {
        std::vector<int> order = computeOrder(keys, filter, sortKey, descending);
        QMetaObject::invokeMethod(
            this,
            [this, order = std::move(order), generation]() {
                if (m_rebuildThread.joinable()) {
                    m_rebuildThread.join();
                }
                m_rebuildRunning = false;
                if (generation == m_rebuildGeneration) {
                    applyOrder(std::move(order));
                }
                if (m_rebuildQueued) {
                    m_rebuildQueued = false;
                    requestRebuild();
                }
            },
            Qt::QueuedConnection);
    });
}

std::vector<DirectoryModel::SortKey> DirectoryModel::snapshotKeys() const
{
    std::vector<SortKey> keys;
    if (m_source == nullptr) {
        return keys;
    }
    const std::vector<Entry> &entries = m_source->entries();
    keys.reserve(entries.size());
    for (int index = 0; index < int(entries.size()); ++index) {
        const Entry &entry = entries[static_cast<size_t>(index)];
        SortKey key;
        key.index = index;
        key.isDir = entry.isDir;
        key.size = entry.size;
        key.modified = entry.modified;
        key.name = entry.name;
        key.extension = entry.extension;
        keys.push_back(std::move(key));
    }
    return keys;
}

std::vector<int> DirectoryModel::computeOrder(const std::vector<SortKey> &keys,
                                              const QString &filter, const QString &sortKey,
                                              bool descending)
{
    std::vector<int> order;
    order.reserve(keys.size());

    const QString needle = filter.toLower();
    for (const SortKey &key : keys) {
        if (!needle.isEmpty() && !key.name.toLower().contains(needle)) {
            continue;
        }
        order.push_back(key.index);
    }

    // "none"（或空）= 保持 Source 到达顺序：此电脑页要按 [文件夹][设备][网络] 分组渲染，
    // 一旦按名称重排，任务书里的 folderCount()/deviceCount() 边界就对不上行了。
    if (sortKey.isEmpty() || sortKey == QLatin1String("none")) {
        return order;
    }

    std::vector<const SortKey *> byIndex(keys.size(), nullptr);
    for (const SortKey &key : keys) {
        if (key.index >= 0 && key.index < int(byIndex.size())) {
            byIndex[static_cast<size_t>(key.index)] = &key;
        }
    }

    std::stable_sort(order.begin(), order.end(),
                     [&byIndex, sortKey, descending](int lhs, int rhs) {
                         const SortKey *left = byIndex[static_cast<size_t>(lhs)];
                         const SortKey *right = byIndex[static_cast<size_t>(rhs)];
                         if (left == nullptr || right == nullptr) {
                             return lhs < rhs;
                         }
                         if (left->isDir != right->isDir) {
                             return left->isDir;
                         }
                         int result = 0;
                         if (sortKey == QLatin1String("size")) {
                             result = left->size < right->size
                                          ? -1
                                          : (left->size > right->size ? 1 : 0);
                         } else if (sortKey == QLatin1String("modified")) {
                             result = left->modified < right->modified
                                          ? -1
                                          : (left->modified > right->modified ? 1 : 0);
                         } else if (sortKey == QLatin1String("type")) {
                             result = left->extension.compare(right->extension,
                                                              Qt::CaseInsensitive);
                         }
                         if (result == 0) {
                             result = QString::localeAwareCompare(left->name, right->name);
                         }
                         return descending ? result > 0 : result < 0;
                     });
    return order;
}

void DirectoryModel::applyOrder(std::vector<int> order)
{
    m_sortMs = int(m_sortClock.elapsed());
    beginResetModel();
    m_visible = std::move(order);
    endResetModel();
    emit countChanged();
    emit loadStatsChanged();
}
