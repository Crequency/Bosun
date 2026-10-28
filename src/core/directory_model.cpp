#include "core/directory_model.h"

#include "core/file_utils.h"
#include "core/fs_source.h"
#include "core/this_pc_source.h"

#include <QDir>
#include <QElapsedTimer>

#include <algorithm>
#include <atomic>

using namespace bosun;

namespace {

std::atomic<qint64> &probeDataCalls()
{
    static std::atomic<qint64> calls{0};
    return calls;
}

} // namespace

DirectoryModel::DirectoryModel(QObject *parent)
    : QAbstractListModel(parent)
{
}

DirectoryModel::~DirectoryModel()
{
    // 源是 this 的子对象，析构顺序由 QObject 决定；这里先让后台枚举停下来，
    // 否则工作线程可能在 QObject 析构之后还往缓冲里写（虽然缓冲是 shared_ptr，不会崩，
    // 但继续扫目录纯属浪费 IO）。
    if (m_source != nullptr) {
        m_source->cancel();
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
    probeDataCalls().fetch_add(1, std::memory_order_relaxed);
    if (!index.isValid()) {
        return {};
    }
    // TEMP-PROBE（task-40）：用环境变量切换"data() 变空"，把模型取数成本和 Qt 自身簿记分开。
    static const bool probeEmptyData = qEnvironmentVariableIsSet("BOSUN_PROBE_EMPTY_DATA");
    if (probeEmptyData) {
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
    // reset 之后源里可能已经装好整批条目（replaceEntries），所以这里要按新内容重建可见集，
    // 而不是简单清空：单次 reset 让 QML 只重排可见区，10 万行也不会卡。
    rebuildVisible();
}

void DirectoryModel::handleSourceRowsInserted(int first, int last)
{
    qInfo("[probe] model rowsInserted %d..%d visible=%d", first, last, count());
    if (m_source == nullptr || last < first) {
        return;
    }
    if (!m_filter.isEmpty()) {
        // 有名称过滤时无法「尾部追加」：过滤命中的新条目会插在中间，只能整体重建。
        rebuildVisible();
        return;
    }

    if (!m_firstBatchSeen) {
        m_firstBatchSeen = true;
        m_firstBatchMs = int(m_loadClock.elapsed());
        emit loadStatsChanged();
    }

    const int added = last - first + 1;
    const int offset = int(m_visible.size());
    QElapsedTimer probeInsert;
    probeInsert.start();
    const qint64 probeCallsBefore = probeDataCalls().load();
    beginInsertRows(QModelIndex(), offset, offset + added - 1);
    for (int index = first; index <= last; ++index) {
        m_visible.push_back(index);
    }
    endInsertRows();
    qInfo("[probe] begin->end %lld ms for %d rows (offset %d) dataCalls=%lld",
          (long long)probeInsert.elapsed(), added, offset,
          (long long)(probeDataCalls().load() - probeCallsBefore));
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
        QElapsedTimer sortClock;
        sortClock.start();
        applySort();
        m_sortMs = int(sortClock.elapsed());
        qInfo("[probe] model ready loadMs=%d sortMs=%d visible=%d", m_loadMs, m_sortMs, count());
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
    applySort();
}

void DirectoryModel::setSortDescending(bool enabled)
{
    if (m_sortDescending == enabled) {
        return;
    }
    m_sortDescending = enabled;
    emit sortDescendingChanged();
    applySort();
}

void DirectoryModel::setFilter(const QString &text)
{
    if (m_filter == text) {
        return;
    }
    m_filter = text;
    emit filterChanged();
    rebuildVisible();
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
    applySort();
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

void DirectoryModel::applySort()
{
    rebuildVisible();
}

void DirectoryModel::rebuildVisible()
{
    beginResetModel();
    m_visible.clear();

    if (m_source != nullptr) {
        const std::vector<Entry> &entries = m_source->entries();
        const QString needle = m_filter.toLower();
        m_visible.reserve(entries.size());
        for (int index = 0; index < int(entries.size()); ++index) {
            if (!needle.isEmpty()
                && !entries[static_cast<size_t>(index)].name.toLower().contains(needle)) {
                continue;
            }
            m_visible.push_back(index);
        }
        sortVisible(entries);
    }

    endResetModel();
    emit countChanged();
}

void DirectoryModel::sortVisible(const std::vector<Entry> &entries)
{
    const QString key = m_sortKey;
    if (key.isEmpty() || key == QLatin1String("none")) {
        return;
    }
    const bool descending = m_sortDescending;

    std::stable_sort(m_visible.begin(), m_visible.end(),
                     [&entries, key, descending](int lhs, int rhs) {
                         const Entry &left = entries[static_cast<size_t>(lhs)];
                         const Entry &right = entries[static_cast<size_t>(rhs)];
                         if (left.isDir != right.isDir) {
                             return left.isDir;
                         }
                         int result = 0;
                         if (key == QLatin1String("size")) {
                             result = left.size < right.size ? -1 : (left.size > right.size ? 1 : 0);
                         } else if (key == QLatin1String("modified")) {
                             result = left.modified < right.modified
                                          ? -1
                                          : (left.modified > right.modified ? 1 : 0);
                         } else if (key == QLatin1String("type")) {
                             result = left.extension.compare(right.extension, Qt::CaseInsensitive);
                         }
                         if (result == 0) {
                             result = QString::localeAwareCompare(left.name, right.name);
                         }
                         return descending ? result > 0 : result < 0;
                     });
}
