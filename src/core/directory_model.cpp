#include "core/directory_model.h"

#include "core/file_utils.h"
#include "platform/win_fs.h"

#include <QDir>
#include <QThreadPool>

#include <algorithm>

using namespace bosun;

struct DirectoryModel::LoadState
{
    QMutex mutex;
    std::vector<FileEntry> buffer;
    bool done = false;
    QString error;
    std::atomic_bool cancel{false};
};

DirectoryModel::DirectoryModel(QObject *parent)
    : QAbstractListModel(parent)
{
    m_flushTimer.setInterval(30);
    m_flushTimer.setSingleShot(false);
    connect(&m_flushTimer, &QTimer::timeout, this, &DirectoryModel::flushPending);
}

DirectoryModel::~DirectoryModel()
{
    cancelCurrent();
}

void DirectoryModel::cancelCurrent()
{
    if (m_state) {
        m_state->cancel.store(true, std::memory_order_relaxed);
        m_state.reset();
    }
    m_flushTimer.stop();
}

int DirectoryModel::rowCount(const QModelIndex &parent) const
{
    if (parent.isValid()) {
        return 0;
    }
    return int(m_entries.size());
}

QVariant DirectoryModel::data(const QModelIndex &index, int role) const
{
    if (!index.isValid() || index.row() < 0 || index.row() >= int(m_entries.size())) {
        return {};
    }

    const FileEntry &entry = m_entries[static_cast<size_t>(index.row())];
    switch (role) {
    case Qt::DisplayRole:
    case NameRole:
        return entry.name;
    case PathRole:
        return entry.path;
    case SizeRole:
        return entry.size;
    case SizeTextRole:
        return entry.isDir ? QString() : formatSize(entry.size);
    case ModifiedRole:
        return entry.modified;
    case ModifiedTextRole:
        return formatDateTime(entry.modified);
    case IsDirRole:
        return entry.isDir;
    case ExtensionRole:
        return entry.extension;
    case HiddenRole:
        return entry.isHidden;
    case TypeTextRole:
        return typeTextFor(entry.extension, entry.isDir);
    case IsImageRole:
        return !entry.isDir && isImageExtension(entry.extension);
    case IsLinkRole:
        // 快捷方式在文件系统层面不是重解析点，但列表里要和符号链接一样戴角标。
        return entry.isSymlink || entry.extension == QLatin1String("lnk");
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
    };
}

void DirectoryModel::setPath(const QString &path)
{
    const QString cleaned = QDir::cleanPath(path);
    if (cleaned == m_path) {
        return;
    }
    m_path = cleaned;
    emit pathChanged();
    reload();
}

void DirectoryModel::setShowHidden(bool enabled)
{
    if (m_showHidden == enabled) {
        return;
    }
    m_showHidden = enabled;
    emit showHiddenChanged();
    reload();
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
    if (row < 0 || row >= int(m_entries.size())) {
        return {};
    }
    return m_entries[static_cast<size_t>(row)].path;
}

QString DirectoryModel::nameAt(int row) const
{
    if (row < 0 || row >= int(m_entries.size())) {
        return {};
    }
    return m_entries[static_cast<size_t>(row)].name;
}

int DirectoryModel::indexOfPath(const QString &path) const
{
    for (size_t i = 0; i < m_entries.size(); ++i) {
        if (m_entries[i].path.compare(path, Qt::CaseInsensitive) == 0) {
            return int(i);
        }
    }
    return -1;
}

bool DirectoryModel::isDirAt(int row) const
{
    if (row < 0 || row >= int(m_entries.size())) {
        return false;
    }
    return m_entries[static_cast<size_t>(row)].isDir;
}

QString DirectoryModel::parentPath() const
{
    return bosun::parentPath(m_path);
}

void DirectoryModel::reload()
{
    cancelCurrent();

    beginResetModel();
    m_allEntries.clear();
    m_entries.clear();
    endResetModel();

    m_errorString.clear();
    emit errorStringChanged();
    emit countChanged();

    if (m_path.isEmpty()) {
        return;
    }

    startLoad();
}

void DirectoryModel::startLoad()
{
    auto state = std::make_shared<LoadState>();
    m_state = state;

    const QString path = m_path;
    const bool showHidden = m_showHidden;

    m_loading = true;
    emit loadingChanged();

    m_flushTimer.start();

    QThreadPool::globalInstance()->start([state, path, showHidden]() {
        QString error;
        const std::atomic_bool *cancel = &state->cancel;

        bosun::platform::enumerateDirectory(
            path,
            [state, showHidden](FileEntry &&entry) {
                if (!showHidden && entry.isHidden) {
                    return;
                }
                QMutexLocker locker(&state->mutex);
                state->buffer.push_back(std::move(entry));
            },
            cancel,
            &error);

        QMutexLocker locker(&state->mutex);
        if (!error.isEmpty()) {
            state->error = error;
        }
        state->done = true;
    });
}

void DirectoryModel::flushPending()
{
    auto state = m_state;
    if (!state) {
        m_flushTimer.stop();
        return;
    }

    std::vector<FileEntry> batch;
    bool done = false;
    QString error;
    {
        QMutexLocker locker(&state->mutex);
        batch.swap(state->buffer);
        done = state->done;
        error = state->error;
    }

    if (!batch.empty()) {
        const size_t before = m_allEntries.size();
        m_allEntries.insert(m_allEntries.end(), batch.begin(), batch.end());

        if (m_filter.isEmpty()) {
            // 无过滤时直接追加，避免整体重建
            const int first = int(m_entries.size());
            const int last = first + int(batch.size()) - 1;
            beginInsertRows(QModelIndex(), first, last);
            m_entries.insert(m_entries.end(), batch.begin(), batch.end());
            endInsertRows();
            emit countChanged();
        } else {
            rebuildVisible();
        }
        Q_UNUSED(before);
    }

    if (done) {
        finishLoad(state);
    }
}

void DirectoryModel::finishLoad(const std::shared_ptr<LoadState> &state)
{
    m_flushTimer.stop();

    if (!state->error.isEmpty()) {
        m_errorString = state->error;
        emit errorStringChanged();
    }

    if (m_state == state) {
        m_state.reset();
    }

    m_loading = false;
    emit loadingChanged();

    applySort();
}

void DirectoryModel::rebuildVisible()
{
    beginResetModel();
    m_entries.clear();

    if (m_filter.isEmpty()) {
        m_entries = m_allEntries;
    } else {
        const QString needle = m_filter.toLower();
        m_entries.reserve(m_allEntries.size());
        for (const FileEntry &entry : m_allEntries) {
            if (entry.name.toLower().contains(needle)) {
                m_entries.push_back(entry);
            }
        }
    }

    endResetModel();
    emit countChanged();
}

void DirectoryModel::applySort()
{
    if (m_allEntries.empty()) {
        return;
    }

    const QString key = m_sortKey;
    const bool descending = m_sortDescending;

    std::stable_sort(m_allEntries.begin(), m_allEntries.end(),
                     [key, descending](const FileEntry &lhs, const FileEntry &rhs) {
                         if (lhs.isDir != rhs.isDir) {
                             return lhs.isDir;
                         }
                         int result = 0;
                         if (key == QLatin1String("size")) {
                             result = lhs.size < rhs.size ? -1 : (lhs.size > rhs.size ? 1 : 0);
                         } else if (key == QLatin1String("modified")) {
                             result = lhs.modified < rhs.modified ? -1 : (lhs.modified > rhs.modified ? 1 : 0);
                         } else if (key == QLatin1String("type")) {
                             result = lhs.extension.compare(rhs.extension, Qt::CaseInsensitive);
                         }
                         if (result == 0) {
                             result = QString::localeAwareCompare(lhs.name, rhs.name);
                         }
                         return descending ? result > 0 : result < 0;
                     });

    rebuildVisible();
}
