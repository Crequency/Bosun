#include "core/search_index.h"

#include "core/file_utils.h"
#include "core/search_storage.h"
#include "platform/everything_index.h"
#include "platform/fs_walker.h"
#include "platform/usn_journal.h"

#include <QDateTime>
#include <QDir>
#include <QElapsedTimer>
#include <QFileInfo>
#include <QLocale>
#include <QVariantMap>

#include <algorithm>
#include <limits>
#include <unordered_map>
#include <vector>

namespace {

/// NTFS 根目录的 MFT 记录号：卷上的一级条目（父目录就是卷根）都以它为父引用号。
constexpr quint64 kVolumeRootFrn = 5;

/// 父链回溯深度上限：既是环/脏数据的保险丝，也顺带限制能解析的路径层级。
constexpr quint32 kMaxChainDepth = 1024;

/// 建索引时把已扫描条目数推给 UI 的最小间隔，避免进度信号把主线程淹了。
constexpr qint64 kProgressIntervalMs = 120;

constexpr quint32 kUnresolvedDepth = 0xFFFFFFFFu;
constexpr quint32 kOrphanDepth = 0xFFFFFFFEu;

enum UsnFlag : quint8
{
    UsnIsDirectory = 1u << 0,
    UsnIsReparsePoint = 1u << 1,
    UsnIsDeleted = 1u << 2,
};

QString normalizedRoot(const QString &raw)
{
    QString path = raw.trimmed();
    if (path.isEmpty()) {
        return QString();
    }
    path = QDir::toNativeSeparators(path);
    if (path.size() == 2 && path.at(1) == QLatin1Char(':')) {
        path += QLatin1Char('\\');
    }
    return path;
}

bool isDriveRoot(const QString &path)
{
    return path.size() == 3 && path.at(1) == QLatin1Char(':') && path.at(2) == QLatin1Char('\\');
}

QString formatCount(quint64 value)
{
    return QLocale().toString(qint64(value));
}

/// 在小写名字池上做子串查找。手写而不是 std::search：这里退化为按首码元筛选的
/// 朴素匹配，编译器能把内层循环向量化，百万条名字上比通用算法快。
int findCodeUnits(const char16_t *haystack, int haystackLength, const char16_t *needle,
                  int needleLength)
{
    const int lastOffset = haystackLength - needleLength;
    const char16_t first = needle[0];
    for (int offset = 0; offset <= lastOffset; ++offset) {
        if (haystack[offset] != first) {
            continue;
        }
        int probe = 1;
        while (probe < needleLength && haystack[offset + probe] == needle[probe]) {
            ++probe;
        }
        if (probe == needleLength) {
            return offset;
        }
    }
    return -1;
}

struct MatchCandidate
{
    quint32 index = 0;
    quint32 rank = 0;     ///< 0 完全相等 / 1 前缀命中 / 2 子串命中
    quint32 position = 0; ///< 命中的码元偏移，只在同 rank 时比较
    quint32 pathLength = 0;
};

/// 把目录遍历回调直接落到 SearchStorage 上；并发安全由 SearchStorage 的单锁保证。
class StorageWalker : public bosun::platform::WalkVisitor
{
public:
    explicit StorageWalker(bosun::SearchStorage &storage)
        : m_storage(storage)
    {
    }

    quint32 onDirectory(quint32 parentDirId, const char16_t *name, int nameLength) override
    {
        return m_storage.addDirectory(parentDirId, name, nameLength);
    }

    void onFile(quint32 parentDirId, const char16_t *name, int nameLength, quint64 size) override
    {
        m_storage.addFile(parentDirId, name, nameLength, size, true);
    }

private:
    bosun::SearchStorage &m_storage;
};

struct UsnRawRecord
{
    quint64 parentFrn = 0;
    quint64 usn = 0;
    quint32 nameOff = 0;
    quint32 nameLen = 0;
    quint8 flags = 0;
};

quint8 packUsnFlags(const bosun::platform::UsnRecordView &view)
{
    quint8 flags = 0;
    if (view.isDirectory) {
        flags |= UsnIsDirectory;
    }
    if (view.isReparsePoint) {
        flags |= UsnIsReparsePoint;
    }
    if (view.deleted) {
        flags |= UsnIsDeleted;
    }
    return flags;
}

/// 把 USN 记录流还原成目录树并写进 storage。
///
/// 返回 false 时 storage 一定没被改动过（只有枚举阶段会失败）；解析阶段被取消则是
/// 部分条目——调用方看到 cancel 置位会直接放弃整轮索引。
bool buildFromUsnVolume(const QString &volumeRoot, bosun::SearchStorage &storage,
                        const std::atomic_bool *cancel,
                        const std::function<void(quint64)> &progress, QString *error)
{
    std::vector<char16_t> names;
    names.reserve(1u << 20);
    std::vector<UsnRawRecord> records;
    records.reserve(1u << 18);
    std::unordered_map<quint64, quint32> indexByFrn;
    indexByFrn.reserve(1u << 18);

    const bosun::platform::UsnEnumResult enumerated = bosun::platform::enumerateVolume(
        volumeRoot,
        [&](const bosun::platform::UsnRecordView &view) {
            if (view.name == nullptr || view.nameLength <= 0 || view.nameLength > 255) {
                return;
            }
            const auto found = indexByFrn.find(view.frn);
            if (found != indexByFrn.end()) {
                UsnRawRecord &existing = records[found->second];
                if (view.usn <= existing.usn) {
                    return; ///< 同一 FRN 的旧记录，只保留最新那条
                }
                existing.parentFrn = view.parentFrn;
                existing.usn = view.usn;
                existing.nameOff = quint32(names.size());
                existing.nameLen = quint32(view.nameLength);
                existing.flags = packUsnFlags(view);
                names.insert(names.end(), view.name, view.name + view.nameLength);
                return;
            }

            UsnRawRecord record;
            record.parentFrn = view.parentFrn;
            record.usn = view.usn;
            record.nameOff = quint32(names.size());
            record.nameLen = quint32(view.nameLength);
            record.flags = packUsnFlags(view);
            names.insert(names.end(), view.name, view.name + view.nameLength);
            indexByFrn.emplace(view.frn, quint32(records.size()));
            records.push_back(record);

            if ((records.size() & 0x3FFFF) == 0 && progress) {
                progress(records.size());
            }
        },
        cancel);

    if (!enumerated.ok) {
        if (error != nullptr) {
            *error = enumerated.cancelled ? QStringLiteral("已取消") : enumerated.error;
        }
        return false;
    }

    const quint32 count = quint32(records.size());
    if (count == 0) {
        if (error != nullptr) {
            *error = QStringLiteral("%1 的 USN 日志里没有记录").arg(volumeRoot);
        }
        return false;
    }

    // 第一遍：沿父链回溯算出每条记录的层级。父记录不在枚举结果里（已删除）或出现环，
    // 整条链标成 orphan 丢掉——这类记录拼不出可信路径。
    std::vector<quint32> depth(count, kUnresolvedDepth);
    std::vector<quint32> chain;
    chain.reserve(64);
    for (quint32 index = 0; index < count; ++index) {
        if (depth[index] != kUnresolvedDepth) {
            continue;
        }

        chain.clear();
        quint32 cursor = index;
        bool anchored = false;
        while (cursor != kUnresolvedDepth) {
            const quint32 cursorDepth = depth[cursor];
            if (cursorDepth == kOrphanDepth) {
                break;
            }
            if (cursorDepth != kUnresolvedDepth) {
                anchored = true;
                break;
            }
            if (chain.size() > kMaxChainDepth) {
                break;
            }

            if (records[cursor].parentFrn == kVolumeRootFrn) {
                depth[cursor] = 0;
                anchored = true;
                break;
            }
            const auto parent = indexByFrn.find(records[cursor].parentFrn);
            if (parent == indexByFrn.end()) {
                depth[cursor] = kOrphanDepth;
                break;
            }
            chain.push_back(cursor);
            cursor = parent->second;
        }

        if (!anchored) {
            for (quint32 pending : chain) {
                depth[pending] = kOrphanDepth;
            }
            if (depth[cursor] == kUnresolvedDepth) {
                depth[cursor] = kOrphanDepth;
            }
            continue;
        }

        quint32 next = depth[cursor];
        for (auto it = chain.rbegin(); it != chain.rend(); ++it) {
            depth[*it] = ++next;
        }
    }

    // 第二遍：按层级从浅到深建树，保证子目录解析时父目录路径已经在池里。
    std::vector<quint32> order;
    order.reserve(count);
    for (quint32 index = 0; index < count; ++index) {
        if (depth[index] != kOrphanDepth) {
            order.push_back(index);
        }
    }
    std::sort(order.begin(), order.end(),
              [&depth](quint32 lhs, quint32 rhs) { return depth[lhs] < depth[rhs]; });

    const quint32 rootDirId = storage.addRootDirectory(volumeRoot);
    std::vector<quint32> dirIds(count, bosun::platform::InvalidDirectoryId);
    std::vector<quint8> dropped(count, 0);

    for (quint32 done = 0; done < quint32(order.size()); ++done) {
        if (cancel != nullptr && cancel->load(std::memory_order_relaxed)) {
            if (error != nullptr) {
                *error = QStringLiteral("已取消");
            }
            return false;
        }

        const quint32 index = order[done];
        const UsnRawRecord &record = records[index];
        if (dropped[index] != 0 || (record.flags & UsnIsDeleted) != 0) {
            dropped[index] = 1;
            continue;
        }

        quint32 parentDirId = bosun::platform::InvalidDirectoryId;
        if (record.parentFrn == kVolumeRootFrn) {
            parentDirId = rootDirId;
        } else {
            const auto parent = indexByFrn.find(record.parentFrn);
            if (parent != indexByFrn.end()) {
                parentDirId = dirIds[parent->second];
            }
            if (parentDirId == bosun::platform::InvalidDirectoryId) {
                dropped[index] = 1;
                continue;
            }
        }

        const char16_t *name = names.data() + record.nameOff;
        if (bosun::platform::isSkippedSystemEntry(name, int(record.nameLen))) {
            dropped[index] = 1;
            continue;
        }

        if ((record.flags & UsnIsDirectory) != 0) {
            if ((record.flags & UsnIsReparsePoint) != 0) {
                dropped[index] = 1;
                continue;
            }
            dirIds[index] = storage.addDirectory(parentDirId, name, int(record.nameLen));
        } else {
            storage.addFile(parentDirId, name, int(record.nameLen), 0, false);
        }

        if ((done & 0xFFFF) == 0 && progress) {
            progress(storage.itemCount());
        }
    }

    return true;
}

/// 把用户输入和索引根拼成 Everything 的查询串。
///
/// 为什么必须拼：Everything 按名字升序回前 N 条，如果只在本地按根过滤，根内的命中很可能
/// 全被别的目录挤出前 N 条（本机实测「在 D:\Temp\Bosun-Test 里搜 note」只活下来 1 条，
/// 而实际有 13 条）。它的 path: 过滤器是「路径包含」语义，正好能把回包压回根附近；
/// 精确的前缀过滤仍在本地做一遍，语义不打折。多个根用 | 连（实测 1.4.1 支持）。
/// 路径里不可能出现双引号（NTFS 文件名禁止），所以这里的引号不会被内容破坏。
QString composeEverythingQuery(const QString &text, const QStringList &roots)
{
    if (roots.isEmpty()) {
        return text;
    }
    QStringList filters;
    filters.reserve(roots.size());
    for (const QString &root : roots) {
        filters.append(QStringLiteral("path:\"%1\"").arg(root));
    }
    return text + QLatin1Char(' ') + filters.join(QLatin1Char('|'));
}

/// Everything 的命中转成 QML 用的 QVariantList。
///
/// 这里补上两件 Everything 不做的事：
///   - 根目录的精确过滤：查询串里的 path: 只是「路径包含」，边界会越过去
///     （Bosun-Test 与 Bosun-Test2、C:\Program Files 与 C:\Program Files (x86)），
///     所以再按前缀筛一遍；
///   - 排序：后端换了，用户看到的顺序不该跟着跳，所以沿用本地索引那套
///     「完全相等 > 前缀命中 > 位置靠前 > 路径短」。
QVariantList buildEverythingHits(const QVector<bosun::platform::EverythingIndex::Hit> &raw,
                                 const QStringList &roots, const QString &needle, int limit)
{
    struct Candidate
    {
        const bosun::platform::EverythingIndex::Hit *hit = nullptr;
        quint32 rank = 0;     ///< 0 完全相等 / 1 前缀命中 / 2 子串命中
        quint32 position = 0; ///< 命中的码元偏移，只在同 rank 时比较
    };

    const QString lowered = needle.toLower();
    std::vector<Candidate> candidates;
    candidates.reserve(size_t(raw.size()));
    for (const bosun::platform::EverythingIndex::Hit &hit : raw) {
        if (!roots.isEmpty()) {
            bool insideRoot = false;
            for (const QString &root : roots) {
                if (hit.path.startsWith(root, Qt::CaseInsensitive)) {
                    insideRoot = true;
                    break;
                }
            }
            if (!insideRoot) {
                continue;
            }
        }

        const QString nameKey = hit.name.toLower();
        const qsizetype position = nameKey.indexOf(lowered);
        if (position < 0) {
            continue;
        }

        Candidate candidate;
        candidate.hit = &hit;
        candidate.rank = nameKey.size() == lowered.size() ? 0u : (position == 0 ? 1u : 2u);
        candidate.position = quint32(position);
        candidates.push_back(candidate);
    }

    std::sort(candidates.begin(), candidates.end(),
              [](const Candidate &lhs, const Candidate &rhs) {
                  if (lhs.rank != rhs.rank) {
                      return lhs.rank < rhs.rank;
                  }
                  if (lhs.position != rhs.position) {
                      return lhs.position < rhs.position;
                  }
                  const qsizetype leftLength = lhs.hit->path.size();
                  const qsizetype rightLength = rhs.hit->path.size();
                  if (leftLength != rightLength) {
                      return leftLength < rightLength;
                  }
                  return lhs.hit->path < rhs.hit->path;
              });

    const size_t emitCount = std::min(candidates.size(), size_t(std::max(limit, 0)));
    QVariantList hits;
    hits.reserve(int(emitCount));
    for (size_t index = 0; index < emitCount; ++index) {
        const bosun::platform::EverythingIndex::Hit &hit = *candidates[index].hit;
        const qint64 size = hit.isDir ? 0 : qint64(hit.size);

        QVariantMap entry;
        entry.insert(QStringLiteral("path"), hit.path);
        entry.insert(QStringLiteral("name"), hit.name);
        entry.insert(QStringLiteral("isDir"), hit.isDir);
        entry.insert(QStringLiteral("size"), size);
        entry.insert(QStringLiteral("sizeText"),
                     hit.isDir ? QString()
                               : (hit.sizeKnown ? bosun::formatSize(size) : QStringLiteral("—")));
        hits.append(entry);
    }
    return hits;
}

} // namespace

SearchIndex::SearchIndex(QObject *parent)
    : QObject(parent)
    , m_everything(std::make_unique<bosun::platform::EverythingIndex>())
{
}

SearchIndex::~SearchIndex()
{
    if (m_cancel) {
        m_cancel->store(true, std::memory_order_relaxed);
    }
    if (m_worker.joinable()) {
        m_worker.join();
    }
}

void SearchIndex::setRoots(const QStringList &roots)
{
    QStringList normalized;
    for (const QString &root : roots) {
        const QString path = normalizedRoot(root);
        if (!path.isEmpty() && !normalized.contains(path)) {
            normalized.append(path);
        }
    }
    if (normalized == m_roots) {
        return;
    }
    m_roots = normalized;
    emit rootsChanged();
}

int SearchIndex::entryCount() const
{
    if (m_state == Building) {
        return m_liveCount.load(std::memory_order_relaxed);
    }
    if (m_backend == Backend::Everything) {
        // Everything 的条目数动辄几百万，int 装不下就先夹住——它只用于状态栏展示。
        return int(std::min<quint64>(m_everythingItems, quint64(std::numeric_limits<int>::max())));
    }
    return m_storage ? int(m_storage->itemCount()) : 0;
}

void SearchIndex::build()
{
    if (m_state == Building) {
        return;
    }
    if (m_worker.joinable()) {
        m_worker.join();
    }

    const quint64 generation = ++m_generation;
    m_cancel = std::make_shared<std::atomic_bool>(false);
    m_liveCount.store(0, std::memory_order_relaxed);
    m_lastProgressMs.store(0, std::memory_order_relaxed);

    // Everything 已经维护好整盘索引：能连上就立刻可用，省掉自己扫一遍的几分钟。
    if (attachEverything()) {
        return;
    }

    setState(Building, QStringLiteral("正在建立索引…"));
    emit progressChanged();

    const QStringList roots = m_roots;
    const std::shared_ptr<std::atomic_bool> cancel = m_cancel;
    m_worker = std::thread([this, cancel, roots, generation] {
        runBuild(cancel, roots, generation);
    });
}

void SearchIndex::cancel()
{
    if (m_cancel) {
        m_cancel->store(true, std::memory_order_relaxed);
    }
}

QVariantList SearchIndex::query(const QString &text, int limit)
{
    QVariantList hits;
    const QString trimmed = text.trimmed();
    if (trimmed.isEmpty()) {
        return hits;
    }
    if (limit <= 0) {
        limit = 200;
    }
    limit = std::min(limit, 1000);

    if (m_backend == Backend::Everything) {
        QVector<bosun::platform::EverythingIndex::Hit> raw;
        QString error;
        // 多要一些：根目录过滤之后还要够 limit 条。
        const int wanted = std::min(limit * 3, 1000);
        if (m_everything->query(composeEverythingQuery(trimmed, m_roots), wanted, &raw, &error)) {
            return buildEverythingHits(raw, m_roots, trimmed, limit);
        }
        dropEverything(error);
        return hits;
    }

    if (!m_storage || m_state != Ready) {
        return hits;
    }

    QString needle = trimmed.toLower();

    const bosun::SearchStorage &storage = *m_storage;
    const std::vector<bosun::SearchStorage::Item> &items = storage.items();
    const auto *needleUnits = reinterpret_cast<const char16_t *>(needle.utf16());
    const int needleLength = int(needle.size());

    std::vector<MatchCandidate> candidates;
    candidates.reserve(1024);
    for (quint32 index = 0; index < quint32(items.size()); ++index) {
        const bosun::SearchStorage::Item &item = items[index];
        if (int(item.nameLen) < needleLength) {
            continue;
        }
        const int position = findCodeUnits(storage.lowerNameAt(index), int(item.nameLen),
                                           needleUnits, needleLength);
        if (position < 0) {
            continue;
        }

        MatchCandidate candidate;
        candidate.index = index;
        candidate.rank = (int(item.nameLen) == needleLength) ? 0u : (position == 0 ? 1u : 2u);
        candidate.position = quint32(position);
        candidate.pathLength = storage.itemPathLength(index);
        candidates.push_back(candidate);
    }

    const auto better = [](const MatchCandidate &lhs, const MatchCandidate &rhs) {
        if (lhs.rank != rhs.rank) {
            return lhs.rank < rhs.rank;
        }
        if (lhs.position != rhs.position) {
            return lhs.position < rhs.position;
        }
        if (lhs.pathLength != rhs.pathLength) {
            return lhs.pathLength < rhs.pathLength;
        }
        return lhs.index < rhs.index;
    };

    if (candidates.size() > size_t(limit)) {
        std::partial_sort(candidates.begin(), candidates.begin() + limit, candidates.end(), better);
    } else {
        std::sort(candidates.begin(), candidates.end(), better);
    }

    const size_t emitCount = std::min(candidates.size(), size_t(limit));
    hits.reserve(int(emitCount));
    for (size_t position = 0; position < emitCount; ++position) {
        const quint32 index = candidates[position].index;
        const bool isDir = storage.itemIsDir(index);
        const qint64 size = isDir ? 0 : qint64(items[index].size);

        QVariantMap hit;
        hit.insert(QStringLiteral("path"), storage.itemPath(index));
        hit.insert(QStringLiteral("name"), storage.itemName(index));
        hit.insert(QStringLiteral("isDir"), isDir);
        hit.insert(QStringLiteral("size"), size);
        hit.insert(QStringLiteral("sizeText"),
                   isDir ? QString()
                         : (storage.itemSizeKnown(index) ? bosun::formatSize(size)
                                                         : QStringLiteral("—")));
        hits.append(hit);
    }
    return hits;
}

bool SearchIndex::attachEverything()
{
    if (!m_everything || !m_everything->probe()) {
        return false;
    }

    // 切到 Everything 就把本地索引整个放掉：百万条路径几百 MB，留着也再不会有人查。
    m_storage.reset();
    m_backend = Backend::Everything;
    m_everythingItems = m_everything->totalItems();
    m_liveCount.store(int(std::min<quint64>(m_everythingItems, quint64(std::numeric_limits<int>::max()))),
                      std::memory_order_relaxed);

    m_routeText = m_everything->backendText();
    setState(Ready, QStringLiteral("%1 · %2 项 · 不建本地索引")
                        .arg(m_routeText, formatCount(m_everythingItems)));
    emit progressChanged();
    emit buildFinished(true);
    return true;
}

void SearchIndex::dropEverything(const QString &reason)
{
    if (m_everything) {
        m_everything->disable();
    }
    m_backend = Backend::Local;
    m_everythingItems = 0;
    m_routeText.clear();
    setState(Idle, QStringLiteral("Everything 不可用（%1），回退本地索引…").arg(reason));

    // 现在还在 query() 里（QML 的搜索刷新调进来的），直接 build() 等于在同一个调用栈上
    // 重入索引状态机；交给事件循环更稳。QML 只在 Idle/Failed 时才会自己 build()，
    // 所以不主动排这一下的话，用户得关掉搜索框重开才有结果。
    QMetaObject::invokeMethod(this, [this] { build(); }, Qt::QueuedConnection);
}

void SearchIndex::setState(State state, const QString &status)
{
    const bool stateMoved = m_state != state;
    m_state = state;
    m_statusText = status;
    if (stateMoved) {
        emit stateChanged();
    }
    emit statusChanged();
}

void SearchIndex::postProgress(quint64 count, quint64 generation)
{
    const qint64 now = QDateTime::currentMSecsSinceEpoch();
    const qint64 last = m_lastProgressMs.exchange(now, std::memory_order_relaxed);
    if (now - last < kProgressIntervalMs) {
        return;
    }

    m_liveCount.store(int(std::min<quint64>(count, quint64(std::numeric_limits<int>::max()))),
                      std::memory_order_relaxed);
    QMetaObject::invokeMethod(
        this,
        [this, generation] {
            if (generation != m_generation) {
                return;
            }
            emit progressChanged();
        },
        Qt::QueuedConnection);
}

void SearchIndex::publishBuild(std::shared_ptr<bosun::SearchStorage> storage, State finalState,
                               const QString &status, const QString &route, bool ok,
                               quint64 generation)
{
    QMetaObject::invokeMethod(
        this,
        [this, storage, finalState, status, route, ok, generation] {
            if (generation != m_generation) {
                return;
            }
            if (storage) {
                m_storage = storage;
                m_liveCount.store(int(m_storage->itemCount()), std::memory_order_relaxed);
            }
            m_routeText = route;
            setState(finalState, status);
            emit progressChanged();
            emit buildFinished(ok);
        },
        Qt::QueuedConnection);
}

void SearchIndex::runBuild(const std::shared_ptr<std::atomic_bool> &cancel, const QStringList &roots,
                           quint64 generation)
{
    QElapsedTimer timer;
    timer.start();

    const bool elevated = bosun::platform::isProcessElevated();
    const auto progress = [this, generation](quint64 count) { postProgress(count, generation); };

    QStringList targets = roots;
    if (targets.isEmpty()) {
        targets = bosun::platform::listFixedRoots();
    }

    auto storage = std::make_shared<bosun::SearchStorage>();
    bool usedUsn = false;
    bool usedWalk = false;
    quint32 walkThreads = 0;
    QString failure;

    for (const QString &root : targets) {
        if (cancel->load(std::memory_order_relaxed)) {
            break;
        }

        if (elevated && isDriveRoot(root) && bosun::platform::isNtfsVolume(root)) {
            QString usnError;
            if (buildFromUsnVolume(root, *storage, cancel.get(), progress, &usnError)) {
                usedUsn = true;
                continue;
            }
            if (cancel->load(std::memory_order_relaxed)) {
                break;
            }
            failure = usnError;
        }

        if (!QFileInfo::exists(root)) {
            failure = QStringLiteral("根目录不存在：%1").arg(root);
            continue;
        }

        StorageWalker walker(*storage);
        const quint32 rootDirId = storage->addRootDirectory(root);
        const bosun::platform::WalkResult walked
            = bosun::platform::walkTree(root, rootDirId, walker, cancel.get(), progress);
        if (walked.cancelled) {
            break;
        }
        usedWalk = true;
        walkThreads = std::max(walkThreads, walked.threads);
    }

    if (cancel->load(std::memory_order_relaxed)) {
        publishBuild(nullptr, m_storage ? Ready : Idle, QStringLiteral("索引已取消"),
                     m_routeText, false, generation);
        return;
    }

    const quint64 elapsedMs = quint64(timer.elapsed());
    const quint64 itemCount = storage->itemCount();
    const quint64 payloadMb = storage->payloadBytes() / (1024 * 1024);

    QString route;
    if (usedUsn && usedWalk) {
        route = QStringLiteral("USN 日志 + 目录遍历（%1 线程）").arg(walkThreads);
    } else if (usedUsn) {
        route = QStringLiteral("USN 日志");
    } else if (elevated) {
        route = QStringLiteral("目录遍历（%1 线程）").arg(walkThreads);
    } else {
        route = QStringLiteral("目录遍历（%1 线程，未提权：USN 需要管理员）").arg(walkThreads);
    }

    if (itemCount == 0) {
        const QString reason = failure.isEmpty() ? QStringLiteral("没有可索引的条目") : failure;
        publishBuild(std::move(storage), Failed, QStringLiteral("索引失败：%1").arg(reason), route,
                     false, generation);
        return;
    }

    const QString status = QStringLiteral("%1 · %2 项 · %3 ms · 索引 %4 MB")
                               .arg(route, formatCount(itemCount), formatCount(elapsedMs),
                                    formatCount(payloadMb));
    publishBuild(std::move(storage), Ready, status, route, true, generation);
}